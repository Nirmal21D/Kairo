use std::path::Path;

use sysinfo::{Components, Disks, Pid, ProcessRefreshKind, ProcessesToUpdate, System};

use crate::sampler::{SystemSnapshot, TopProcess};

/// Collects machine metrics and agent self-usage via `sysinfo` without exposing paths or cmdlines.
pub struct MetricsCollector {
    sys: System,
    components: Components,
    disks: Disks,
    self_pid: Option<Pid>,
    last_disk_read_bytes: u64,
    last_disk_write_bytes: u64,
    last_sample_instant: std::time::Instant,
}

impl MetricsCollector {
    pub fn new() -> Self {
        let mut sys = System::new_all();
        sys.refresh_all();
        let components = Components::new_with_refreshed_list();
        let disks = Disks::new_with_refreshed_list();
        let self_pid = sysinfo::get_current_pid().ok();

        Self {
            sys,
            components,
            disks,
            self_pid,
            last_disk_read_bytes: 0,
            last_disk_write_bytes: 0,
            last_sample_instant: std::time::Instant::now(),
        }
    }

    /// Refreshes CPU, RAM, temperature, disk I/O, and top 5 processes (name, CPU%, RAM MB only).
    pub fn collect(&mut self) -> SystemSnapshot {
        self.sys.refresh_cpu_usage();
        self.sys.refresh_memory();
        self.sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing()
                .with_cpu()
                .with_memory()
                .with_disk_usage(),
        );
        self.components.refresh(true);
        self.disks.refresh(true);

        let now = std::time::Instant::now();
        let elapsed_secs = now
            .duration_since(self.last_sample_instant)
            .as_secs_f64()
            .max(0.1);
        self.last_sample_instant = now;

        let cpu_pct = f64::from(self.sys.global_cpu_usage());
        let num_cpus = (self.sys.cpus().len() as f64).max(1.0);
        let ram_used_mb = self.sys.used_memory() as f64 / (1024.0 * 1024.0);
        let ram_total_mb = self.sys.total_memory() as f64 / (1024.0 * 1024.0);

        let temp_c = self
            .components
            .iter()
            .filter_map(|c| c.temperature())
            .filter(|t| t.is_finite() && *t > 0.0)
            .map(f64::from)
            .reduce(f64::max);

        // Sum process disk usage counters when available to estimate KB/s delta.
        let mut total_read = 0u64;
        let mut total_write = 0u64;
        let mut procs: Vec<TopProcess> = Vec::new();
        let mut agent_cpu_pct = 0.0;
        let mut agent_ram_mb = 0.0;

        for (pid, proc_info) in self.sys.processes() {
            let disk = proc_info.disk_usage();
            total_read = total_read.saturating_add(disk.total_read_bytes);
            total_write = total_write.saturating_add(disk.total_written_bytes);

            let norm_cpu = f64::from(proc_info.cpu_usage()) / num_cpus;
            let mem_mb = proc_info.memory() as f64 / (1024.0 * 1024.0);

            if Some(*pid) == self.self_pid {
                agent_cpu_pct = norm_cpu;
                agent_ram_mb = mem_mb;
            }

            let raw_name = proc_info.name().to_string_lossy();
            let clean_name = sanitize_exe_name(&raw_name);
            if !clean_name.is_empty() {
                procs.push(TopProcess {
                    name: clean_name,
                    cpu_pct: norm_cpu,
                    ram_mb: mem_mb,
                });
            }
        }

        let disk_read_kb_s = if self.last_disk_read_bytes > 0 && total_read >= self.last_disk_read_bytes {
            (total_read - self.last_disk_read_bytes) as f64 / 1024.0 / elapsed_secs
        } else {
            0.0
        };
        let disk_write_kb_s =
            if self.last_disk_write_bytes > 0 && total_write >= self.last_disk_write_bytes {
                (total_write - self.last_disk_write_bytes) as f64 / 1024.0 / elapsed_secs
            } else {
                0.0
            };
        self.last_disk_read_bytes = total_read;
        self.last_disk_write_bytes = total_write;

        procs.sort_by(|a, b| {
            b.cpu_pct
                .partial_cmp(&a.cpu_pct)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    b.ram_mb
                        .partial_cmp(&a.ram_mb)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
        });
        procs.truncate(telemetry_core::MAX_TOP_PROCESSES);

        SystemSnapshot {
            cpu_pct,
            ram_used_mb,
            ram_total_mb,
            disk_read_kb_s,
            disk_write_kb_s,
            temp_c,
            top_processes: procs,
            agent_cpu_pct,
            agent_ram_mb,
        }
    }
}

fn sanitize_exe_name(raw: &str) -> String {
    Path::new(raw)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(raw)
        .trim()
        .to_owned()
}

fn is_lock_screen_exe(name: &str) -> bool {
    name.eq_ignore_ascii_case("LockApp.exe") || name.eq_ignore_ascii_case("LogonUI.exe")
}

/// Returns the foreground executable filename only (never window titles or paths),
/// elapsed idle milliseconds since last input (never keystrokes), and lock-screen state.
#[cfg(windows)]
pub fn sample_windows_activity() -> (Option<String>, u64, bool) {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::{
            StationsAndDesktops::{CloseDesktop, OpenInputDesktop},
            SystemInformation::GetTickCount,
            Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW},
        },
        UI::{
            Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
            WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId},
        },
    };

    const DESKTOP_SWITCHDESKTOP: u32 = 0x0100;

    let desktop_locked = unsafe {
        let hdesk = OpenInputDesktop(0, 0, DESKTOP_SWITCHDESKTOP);
        if hdesk.is_null() {
            true
        } else {
            CloseDesktop(hdesk);
            false
        }
    };

    let idle_ms = unsafe {
        let mut lii = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        if GetLastInputInfo(&mut lii) != 0 {
            GetTickCount().wrapping_sub(lii.dwTime) as u64
        } else {
            0
        }
    };

    let raw_app = if desktop_locked {
        None
    } else {
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.is_null() {
                None
            } else {
                let mut pid: u32 = 0;
                GetWindowThreadProcessId(hwnd, &mut pid);
                if pid == 0 {
                    None
                } else {
                    let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                    if handle.is_null() {
                        None
                    } else {
                        let mut buf = [0u16; 512];
                        let mut len = buf.len() as u32;
                        let ok = QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len);
                        CloseHandle(handle);
                        if ok != 0 && len > 0 {
                            let full = String::from_utf16_lossy(&buf[..len as usize]);
                            let name = sanitize_exe_name(&full);
                            if name.is_empty() { None } else { Some(name) }
                        } else {
                            None
                        }
                    }
                }
            }
        }
    };

    // On Windows 11, Win+L often renders LockApp.exe on the user desktop instead of
    // switching away from the input desktop; treat LockApp.exe / LogonUI.exe as locked.
    let is_locked = desktop_locked || raw_app.as_deref().is_some_and(is_lock_screen_exe);
    let active_app = if is_locked { None } else { raw_app };

    (active_app, idle_ms, is_locked)
}

#[cfg(not(windows))]
pub fn sample_windows_activity() -> (Option<String>, u64, bool) {
    (None, 0, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_windows_lock_screen_executables() {
        assert!(is_lock_screen_exe("LockApp.exe"));
        assert!(is_lock_screen_exe("lockapp.exe"));
        assert!(is_lock_screen_exe("LogonUI.exe"));
        assert!(!is_lock_screen_exe("brave.exe"));
    }
}
