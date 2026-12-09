# Backup and Restore Procedure

> [!CAUTION]
> **Store your `restic` repository password in a password manager** (and optionally an offline backup). If you lose the repository password, encrypted backups cannot be recovered.

> [!NOTE]
> **Historical backups are immutable:** Running `telemetry-server purge-app <exe>` only redacts or deletes records in the live `telemetry.db`. Prior `restic` snapshots (and any local staging `telemetry-snapshot.db`) still contain earlier data until they are pruned (`restic forget --prune`) or the repository is recreated.

## Why we never copy the live `.db` file directly

The hub runs SQLite in **WAL mode** (`journal_mode = WAL`). While `telemetry-server` is running, recent committed transactions live in the `-wal` sidecar file until a checkpoint merges them back into the main `.db` file. Copying `.db` directly while the server is running can produce an incomplete or corrupt backup.

Instead, always create a consistent point-in-time snapshot first using `telemetry-server backup --out <snapshot-path>` (which executes SQLite `VACUUM INTO` inside the server), then back up that snapshot with `restic`.

On Windows, `backup-windows.ps1` streams the single snapshot into Restic as `telemetry-snapshot.db`. This avoids restoring the source drive `C:\Users` ACL tree. After a successful encrypted backup, it removes the plaintext staging snapshot and resets ACLs only inside its fixed `backups\restore-verify` cleanup directory.

The current G15 repository is on the same C: drive as the database. It is encrypted and restore-tested, but it does not protect against loss of that drive; use an external or encrypted cloud-synced repository for off-device recovery.

---

## 1. Local Test on Windows (G15)

### Install `restic` (`v0.20.0` for Windows x86_64)
```powershell
New-Item -ItemType Directory -Force -Path "$env:LOCALAPPDATA\Programs\restic" | Out-Null
curl.exe -sSL https://github.com/restic/restic/releases/download/v0.20.0/restic_0.20.0_windows_amd64.zip -o "$env:TEMP\restic.zip"
Expand-Archive -Path "$env:TEMP\restic.zip" -DestinationPath "$env:LOCALAPPDATA\Programs\restic" -Force
Rename-Item "$env:LOCALAPPDATA\Programs\restic\restic_0.20.0_windows_amd64.exe" "$env:LOCALAPPDATA\Programs\restic\restic.exe" -Force
Remove-Item "$env:TEMP\restic.zip" -Force
$env:PATH = "$env:LOCALAPPDATA\Programs\restic;$env:PATH"
restic version
```
*(Add `%LOCALAPPDATA%\Programs\restic` to your User `Path` environment variable if you want `restic` available in future terminals.)*

### Initialize a local test repository & back up a snapshot
```powershell
cd "C:\Nirmal\Personal Pro"
New-Item -ItemType Directory -Force -Path ".\backup-staging", ".\restic-test-repo", ".\restore-test" | Out-Null

# 1. Create a WAL-safe SQLite snapshot (note the printed event count!)
cargo run -p telemetry-server -- --db-path .\telemetry-dev.db backup --out .\backup-staging\telemetry-snapshot.db --overwrite

# 2. Initialize the local restic repo (prompts you to set a password — save it in your password manager!)
restic -r .\restic-test-repo init

# 3. Back up the snapshot
restic -r .\restic-test-repo backup .\backup-staging\telemetry-snapshot.db
restic -r .\restic-test-repo snapshots
```

### Restore into a fresh folder and verify integrity + counts
```powershell
# 1. Restore latest snapshot into .\restore-test
restic -r .\restic-test-repo restore latest --target .\restore-test

# 2. Find the restored snapshot file (restic preserves path structure under .\restore-test)
$restored = Get-ChildItem .\restore-test -Recurse -Filter "telemetry-snapshot.db" | Select-Object -First 1 -ExpandProperty FullName

# 3. Run PRAGMA integrity_check and check row counts on the restored file
cargo run -p telemetry-server -- --db-path $restored verify

# 4. Compare against the original live DB
cargo run -p telemetry-server -- --db-path .\telemetry-dev.db verify
```
Both `verify` runs must show `integrity_check: ok` and identical `devices`, `raw_events`, and `events` counts.

*(Clean up `.\backup-staging`, `.\restic-test-repo`, and `.\restore-test` when done testing—and remember to delete `.\telemetry-dev.db*` before collecting real production data.)*

---

## 2. Production on the Inspiron 3542 (External Drive)

Once the server moves to the Inspiron (`/var/lib/telemetry-hub/telemetry.db`):
1. Mount your external drive (e.g. `/mnt/backup/telemetry-restic`).
2. Initialize the repo once: `restic -r /mnt/backup/telemetry-restic init`.
3. Snapshot first, then back up:
   ```bash
   /opt/telemetry-hub/telemetry-server --db-path /var/lib/telemetry-hub/telemetry.db backup --out /var/lib/telemetry-hub/backup-snapshot.db --overwrite
   restic -r /mnt/backup/telemetry-restic backup /var/lib/telemetry-hub/backup-snapshot.db
   ```
4. Periodically test a restore to `/tmp/restore-test` and run:
   ```bash
   /opt/telemetry-hub/telemetry-server --db-path /tmp/restore-test/.../backup-snapshot.db verify
   ```

---

## 3. Automated Daily Backup & Weekly Verify on Windows ([scripts/backup-windows.ps1](file:///c:/Nirmal/Personal%20Pro/scripts/backup-windows.ps1))

> Do **not** register the scheduled tasks until you have chosen your `RESTIC_REPOSITORY` path (external drive or encrypted cloud-synced folder), initialized the repo, and verified the manual dry test below.

### A. Store repository config and password privately (outside git)
```powershell
$dataDir = "$env:LOCALAPPDATA\PersonalTelemetryHub"
New-Item -ItemType Directory -Force -Path $dataDir | Out-Null

# 1. Store your restic repository password privately
$pwSec = Read-Host "Enter restic repository password" -AsSecureString
$pw = [Runtime.InteropServices.Marshal]::PtrToStringAuto(
    [Runtime.InteropServices.Marshal]::SecureStringToBSTR($pwSec)
)
Set-Content -Path "$dataDir\restic-password" -Value $pw -NoNewline
Remove-Variable pwSec, pw
icacls "$dataDir\restic-password" /inheritance:r /grant:r "$($env:USERNAME):(R,W)"

# 2. Configure repository destination (external drive e.g. E:\PersonalTelemetryHub-restic
#    or cloud-synced folder e.g. C:\Users\nirma\OneDrive\PersonalTelemetryHub-restic)
$repoPath = Read-Host "Enter full RESTIC_REPOSITORY path"
@"
RESTIC_REPOSITORY=$repoPath
RESTIC_PASSWORD_FILE=$dataDir\restic-password
TELEMETRY_DB_PATH=$dataDir\telemetry.db
BACKUP_STAGING_DIR=$dataDir\backups
BACKUP_KEEP_DAILY=14
BACKUP_KEEP_WEEKLY=8
BACKUP_KEEP_MONTHLY=6
"@ | Set-Content -Path "$dataDir\backup.env" -Encoding UTF8
icacls "$dataDir\backup.env" /inheritance:r /grant:r "$($env:USERNAME):(R,W)"

# 3. Initialize the encrypted restic repository once (if new)
$env:RESTIC_REPOSITORY = $repoPath
$env:RESTIC_PASSWORD_FILE = "$dataDir\restic-password"
& "$env:LOCALAPPDATA\Programs\restic\restic.exe" init
Remove-Item Env:RESTIC_REPOSITORY, Env:RESTIC_PASSWORD_FILE
```

### B. Test once manually before registering tasks
```powershell
cd "C:\Nirmal\Personal Pro"
.\scripts\backup-windows.ps1
.\scripts\backup-windows.ps1 -Verify
```
Logs rotate at 5 MB (keeping 3) at `%LOCALAPPDATA%\PersonalTelemetryHub\telemetry-backup.log`.

### C. Register Daily Backup + Weekly Integrity Verify Tasks (Review Before Running)
```powershell
$repoRoot   = "C:\Nirmal\Personal Pro"
$scriptPath = "$repoRoot\scripts\backup-windows.ps1"
$dataDir    = "$env:LOCALAPPDATA\PersonalTelemetryHub"

$principal = New-ScheduledTaskPrincipal -UserId $env:USERNAME -LogonType Interactive -RunLevel Limited
$settings  = New-ScheduledTaskSettingsSet `
    -AllowStartIfOnBatteries `
    -DontStopIfGoingOnBatteries `
    -StartWhenAvailable `
    -ExecutionTimeLimit (New-TimeSpan -Minutes 30) `
    -MultipleInstances IgnoreNew

# 1. Daily backup at 23:15 (runs VACUUM INTO + restic backup + retention prune)
$dailyAction = New-ScheduledTaskAction `
    -Execute "powershell.exe" `
    -Argument "-NoProfile -NonInteractive -WindowStyle Hidden -ExecutionPolicy Bypass -File `"$scriptPath`"" `
    -WorkingDirectory $dataDir
$dailyTrigger = New-ScheduledTaskTrigger -Daily -At 11:15PM
Register-ScheduledTask `
    -TaskName "PersonalTelemetryHubBackup" `
    -Action $dailyAction `
    -Trigger $dailyTrigger `
    -Principal $principal `
    -Settings $settings `
    -Description "Daily WAL-safe SQLite snapshot and encrypted restic backup" `
    -Force

# 2. Weekly integrity check + test restore + telemetry-server verify (Sundays 23:30)
$verifyAction = New-ScheduledTaskAction `
    -Execute "powershell.exe" `
    -Argument "-NoProfile -NonInteractive -WindowStyle Hidden -ExecutionPolicy Bypass -File `"$scriptPath`" -Verify" `
    -WorkingDirectory $dataDir
$verifyTrigger = New-ScheduledTaskTrigger -Weekly -DaysOfWeek Sunday -At 11:30PM
Register-ScheduledTask `
    -TaskName "PersonalTelemetryHubBackupVerify" `
    -Action $verifyAction `
    -Trigger $verifyTrigger `
    -Principal $principal `
    -Settings $settings `
    -Description "Weekly restic integrity check and restored SQLite DB verification" `
    -Force
```
