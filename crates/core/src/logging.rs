//! Size-based log file rotation shared by `telemetry-server` and `telemetry-agent`.

use std::{
    ffi::OsString,
    fs::{File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

/// Default maximum size per active log file before rotation (5 MiB).
pub const DEFAULT_LOG_MAX_BYTES: u64 = 5 * 1024 * 1024;

/// Default number of rotated archive files kept (`.1`, `.2`, `.3`).
pub const DEFAULT_LOG_KEEP_FILES: usize = 3;

/// Size-rotating file writer that renames `<file>` -> `<file>.1` .. `<file>.<keep>`
/// once writes would exceed `max_bytes`.
pub struct RotatingFile {
    base_path: PathBuf,
    max_bytes: u64,
    keep_files: usize,
    file: Option<File>,
    current_bytes: u64,
}

impl RotatingFile {
    /// Opens (or creates) `path` for appending with size-based rotation.
    pub fn open(
        path: impl Into<PathBuf>,
        max_bytes: u64,
        keep_files: usize,
    ) -> io::Result<Self> {
        let base_path = path.into();
        if let Some(parent) = base_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&base_path)?;
        let current_bytes = file.metadata().map(|m| m.len()).unwrap_or(0);

        Ok(Self {
            base_path,
            max_bytes: max_bytes.max(1),
            keep_files,
            file: Some(file),
            current_bytes,
        })
    }

    /// Opens `path` using the project defaults (5 MiB max per file, keep 3 backups).
    pub fn open_default(path: impl Into<PathBuf>) -> io::Result<Self> {
        Self::open(path, DEFAULT_LOG_MAX_BYTES, DEFAULT_LOG_KEEP_FILES)
    }

    fn rotate(&mut self) -> io::Result<()> {
        // Close active handle before renaming so Windows permits file replacement cleanly.
        if let Some(mut f) = self.file.take() {
            let _ = f.flush();
        }

        let mut rename_ok = true;
        if self.keep_files > 0 {
            let oldest = rotated_path(&self.base_path, self.keep_files);
            if oldest.exists() {
                let _ = std::fs::remove_file(&oldest);
            }
            for idx in (2..=self.keep_files).rev() {
                let src = rotated_path(&self.base_path, idx - 1);
                let dst = rotated_path(&self.base_path, idx);
                if src.exists() {
                    let _ = std::fs::rename(&src, &dst);
                }
            }
            if self.base_path.exists() {
                let first = rotated_path(&self.base_path, 1);
                if std::fs::rename(&self.base_path, &first).is_err() {
                    rename_ok = false;
                }
            }
        } else if self.base_path.exists() && std::fs::remove_file(&self.base_path).is_err() {
            rename_ok = false;
        }

        // If an external viewer blocked rename on Windows, fall back to truncating so size stays bounded.
        let file = if rename_ok {
            OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.base_path)?
        } else {
            OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&self.base_path)?
        };
        self.current_bytes = 0;
        self.file = Some(file);
        Ok(())
    }
}

impl Write for RotatingFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.current_bytes > 0
            && self.current_bytes.saturating_add(buf.len() as u64) > self.max_bytes
        {
            self.rotate()?;
        }

        let Some(file) = self.file.as_mut() else {
            return Err(io::Error::other("rotating log file handle is unavailable"));
        };
        let written = file.write(buf)?;
        self.current_bytes = self.current_bytes.saturating_add(written as u64);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        if let Some(file) = self.file.as_mut() {
            file.flush()?;
        }
        Ok(())
    }
}

fn rotated_path(base: &Path, index: usize) -> PathBuf {
    let mut os: OsString = base.as_os_str().to_os_string();
    os.push(format!(".{index}"));
    PathBuf::from(os)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotating_file_rolls_archives_and_prunes_beyond_keep_count() {
        let dir = std::env::temp_dir().join(format!(
            "telemetry_log_rotate_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let log_path = dir.join("app.log");

        // Keep at most 3 rotated backups, max 10 bytes per file.
        let mut writer = RotatingFile::open(&log_path, 10, 3).unwrap();
        for i in 1..=6 {
            writeln!(writer, "entry-{i:02}").unwrap(); // 9 bytes each -> forces rotation every write after 1st
        }
        writer.flush().unwrap();

        assert_eq!(std::fs::read_to_string(&log_path).unwrap(), "entry-06\n");
        assert_eq!(
            std::fs::read_to_string(rotated_path(&log_path, 1)).unwrap(),
            "entry-05\n"
        );
        assert_eq!(
            std::fs::read_to_string(rotated_path(&log_path, 2)).unwrap(),
            "entry-04\n"
        );
        assert_eq!(
            std::fs::read_to_string(rotated_path(&log_path, 3)).unwrap(),
            "entry-03\n"
        );
        assert!(!rotated_path(&log_path, 4).exists());

        drop(writer);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rotating_file_preserves_existing_file_size_on_reopen() {
        let dir = std::env::temp_dir().join(format!(
            "telemetry_log_reopen_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let log_path = dir.join("app.log");
        std::fs::write(&log_path, b"12345678").unwrap();

        let mut writer = RotatingFile::open(&log_path, 10, 3).unwrap();
        // Writing 4 more bytes (8 + 4 > 10) must rotate immediately instead of growing past limit.
        writer.write_all(b"abcd").unwrap();
        writer.flush().unwrap();

        assert_eq!(std::fs::read_to_string(&log_path).unwrap(), "abcd");
        assert_eq!(
            std::fs::read_to_string(rotated_path(&log_path, 1)).unwrap(),
            "12345678"
        );

        drop(writer);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
