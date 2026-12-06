# Windows Server & Laptop Agent Setup (`telemetry-server` + `telemetry-agent`)

This guide installs release builds of both `telemetry-server` and `telemetry-agent` into `%LOCALAPPDATA%\PersonalTelemetryHub\bin`, configures a Tailscale-only Windows Firewall rule, stores secrets in user-restricted files outside the git repository, and registers both Windows Task Scheduler tasks (`At log on`, normal privileges).

> [!NOTE]
> Running `At log on` with `-LogonType Interactive` ("Run only when user is logged on") lets the agent read your foreground executable and idle time without Session 0 isolation, while keeping both tasks running with normal user privileges.

> [!IMPORTANT]
> The new `%LOCALAPPDATA%\PersonalTelemetryHub\telemetry.db` starts empty, and the ListenBrainz connector will automatically re-backfill your full listening history on first run. **No migration of `telemetry-dev.db` is needed** (you can delete `.\telemetry-dev.db*` and `.\telemetry-agent-trial.db*` once you're happy with the clean setup).

---

## 1. Clean Up Trial Artifacts First
```powershell
cd "C:\Nirmal\Personal Pro"
.\target\debug\telemetry-server.exe --db-path .\telemetry-agent-trial.db device revoke g15-agent-test
Remove-Item -Force -ErrorAction SilentlyContinue .\telemetry-agent-trial.db*
Remove-Item -Force -ErrorAction SilentlyContinue "$env:LOCALAPPDATA\PersonalTelemetryHub\agent-trial-buffer.db*"
```

---

## 2. Windows Firewall Rule (Run in an **Administrator** PowerShell)
Allow inbound TCP `8080` **only** from Tailscale's CGNAT range (`100.64.0.0/10`) across any network profile:
```powershell
New-NetFirewallRule `
    -DisplayName "Personal Telemetry Hub (Tailscale 8080)" `
    -Direction Inbound `
    -Protocol TCP `
    -LocalPort 8080 `
    -RemoteAddress 100.64.0.0/10 `
    -Profile Any `
    -Action Allow
```

---

## 3. Install Release Binaries into `%LOCALAPPDATA%\PersonalTelemetryHub\bin`
Run in a normal PowerShell window:
```powershell
cd "C:\Nirmal\Personal Pro"
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
cargo build --release -p telemetry-server -p telemetry-agent

$binDir = "$env:LOCALAPPDATA\PersonalTelemetryHub\bin"
New-Item -ItemType Directory -Force -Path $binDir | Out-Null
Copy-Item ".\target\release\telemetry-server.exe" "$binDir\telemetry-server.exe" -Force
Copy-Item ".\target\release\telemetry-agent.exe"  "$binDir\telemetry-agent.exe"  -Force
```

---

## 4. Create Restricted `server.env` and `agent-token` (Outside the Repo)

### A. Server config file (`%LOCALAPPDATA%\PersonalTelemetryHub\server.env`)
The new `%LOCALAPPDATA%\PersonalTelemetryHub\telemetry.db` starts empty and ListenBrainz will re-backfill automatically (no migration of `telemetry-dev.db` needed):
```powershell
$dataDir = "$env:LOCALAPPDATA\PersonalTelemetryHub"
New-Item -ItemType Directory -Force -Path $dataDir | Out-Null

$tsIp = (& "C:\Program Files\Tailscale\tailscale.exe" ip -4).Trim()
$lbContact = Read-Host "Enter real contact email or repo URL for ListenBrainz User-Agent"
$lbSec = Read-Host "Paste ListenBrainz token" -AsSecureString
$lbToken = [Runtime.InteropServices.Marshal]::PtrToStringAuto(
    [Runtime.InteropServices.Marshal]::SecureStringToBSTR($lbSec)
)

@"
TELEMETRY_DB_PATH=$dataDir\telemetry.db
TELEMETRY_BIND=${tsIp}:8080
TELEMETRY_SERVER_LOG=$dataDir\telemetry-server.log
LISTENBRAINZ_USER=Nirmal21
LISTENBRAINZ_TOKEN=$lbToken
LISTENBRAINZ_CONTACT=$lbContact
"@ | Set-Content -Path "$dataDir\server.env" -Encoding UTF8

Remove-Variable lbSec, lbToken
icacls "$dataDir\server.env" /inheritance:r /grant:r "$($env:USERNAME):(R,W)"
```
*(If the server starts before Tailscale finishes initializing after a reboot, `telemetry-server` retries binding `TELEMETRY_BIND` every 3 seconds until the Tailscale IP is ready.)*

### B. Register your real G15 device and store its token privately
```powershell
& "$env:LOCALAPPDATA\PersonalTelemetryHub\bin\telemetry-server.exe" `
    --db-path "$env:LOCALAPPDATA\PersonalTelemetryHub\telemetry.db" `
    device add g15-windows --kind laptop

$tokSec = Read-Host "Paste real g15-windows token" -AsSecureString
$tok = [Runtime.InteropServices.Marshal]::PtrToStringAuto(
    [Runtime.InteropServices.Marshal]::SecureStringToBSTR($tokSec)
)
Set-Content -Path "$env:LOCALAPPDATA\PersonalTelemetryHub\agent-token" -Value $tok -NoNewline
Remove-Variable tokSec, tok
icacls "$env:LOCALAPPDATA\PersonalTelemetryHub\agent-token" /inheritance:r /grant:r "$($env:USERNAME):(R,W)"
```
*(To rotate a leaked token or re-activate a revoked device later while keeping its ID and event history, run `device rotate g15-windows` instead of `device revoke` + `device add`.)*

---

## 5. Register Both Scheduled Tasks (Review Before Running)

### A. Server Task (`PersonalTelemetryHubServer`)
```powershell
$dataDir   = "$env:LOCALAPPDATA\PersonalTelemetryHub"
$serverExe = "$dataDir\bin\telemetry-server.exe"
$envFile   = "$dataDir\server.env"

$serverAction = New-ScheduledTaskAction `
    -Execute $serverExe `
    -Argument "--env-file `"$envFile`" serve --background" `
    -WorkingDirectory $dataDir

$serverTrigger   = New-ScheduledTaskTrigger -AtLogOn -User $env:USERNAME
$serverPrincipal = New-ScheduledTaskPrincipal -UserId $env:USERNAME -LogonType Interactive -RunLevel Limited
$serverSettings  = New-ScheduledTaskSettingsSet `
    -AllowStartIfOnBatteries `
    -DontStopIfGoingOnBatteries `
    -ExecutionTimeLimit ([TimeSpan]::Zero) `
    -RestartCount 3 `
    -RestartInterval (New-TimeSpan -Minutes 1) `
    -MultipleInstances IgnoreNew

Register-ScheduledTask `
    -TaskName "PersonalTelemetryHubServer" `
    -Action $serverAction `
    -Trigger $serverTrigger `
    -Principal $serverPrincipal `
    -Settings $serverSettings `
    -Description "Personal Telemetry Hub server (reads server.env, retries Tailscale bind)" `
    -Force
```

### B. Agent Task (`PersonalTelemetryHubAgent` — only when logged on)
```powershell
$dataDir   = "$env:LOCALAPPDATA\PersonalTelemetryHub"
$tsIp      = (& "C:\Program Files\Tailscale\tailscale.exe" ip -4).Trim()
$agentExe  = "$dataDir\bin\telemetry-agent.exe"
$tokenFile = "$dataDir\agent-token"

$agentAction = New-ScheduledTaskAction `
    -Execute $agentExe `
    -Argument "--server-url http://${tsIp}:8080 --token-file `"$tokenFile`"" `
    -WorkingDirectory $dataDir

$agentTrigger   = New-ScheduledTaskTrigger -AtLogOn -User $env:USERNAME
$agentPrincipal = New-ScheduledTaskPrincipal -UserId $env:USERNAME -LogonType Interactive -RunLevel Limited
$agentSettings  = New-ScheduledTaskSettingsSet `
    -AllowStartIfOnBatteries `
    -DontStopIfGoingOnBatteries `
    -ExecutionTimeLimit ([TimeSpan]::Zero) `
    -RestartCount 3 `
    -RestartInterval (New-TimeSpan -Minutes 1) `
    -MultipleInstances IgnoreNew

Register-ScheduledTask `
    -TaskName "PersonalTelemetryHubAgent" `
    -Action $agentAction `
    -Trigger $agentTrigger `
    -Principal $agentPrincipal `
    -Settings $agentSettings `
    -Description "Personal Telemetry Hub G15 background collector" `
    -Force
```

---

## 6. Updating & Managing Both Tasks

### Update installed binaries safely ([scripts/update-windows.ps1](file:///c:/Nirmal/Personal%20Pro/scripts/update-windows.ps1))
```powershell
cd "C:\Nirmal\Personal Pro"
.\scripts\update-windows.ps1
```
Builds release binaries for both crates, signals `agent.stop` (waiting up to 8s for `telemetry-agent` to flush `agent_stop` while the server is still up) then `server.stop` (falling back to `Stop-ScheduledTask` / `Stop-Process` only if needed), copies the `.exe`s into `%LOCALAPPDATA%\PersonalTelemetryHub\bin`, and restarts both tasks.

### Start Both Tasks
```powershell
Start-ScheduledTask -TaskName "PersonalTelemetryHubServer"
Start-ScheduledTask -TaskName "PersonalTelemetryHubAgent"
```

### Stop Both Tasks Gracefully
```powershell
New-Item -ItemType File -Path "$env:LOCALAPPDATA\PersonalTelemetryHub\agent.stop"  -Force | Out-Null
New-Item -ItemType File -Path "$env:LOCALAPPDATA\PersonalTelemetryHub\server.stop" -Force | Out-Null
```

### Force-Stop, Disable, or Unregister (Only When Intended)
> Do **not** run these alongside Start above — `Unregister-ScheduledTask` removes the tasks.
```powershell
# Force-stop immediately if needed
Stop-ScheduledTask -TaskName "PersonalTelemetryHubAgent"
Stop-ScheduledTask -TaskName "PersonalTelemetryHubServer"

# Disable (keep definition, stop auto-start at logon)
Disable-ScheduledTask -TaskName "PersonalTelemetryHubAgent"
Disable-ScheduledTask -TaskName "PersonalTelemetryHubServer"

# Unregister (remove completely, e.g. when migrating to the Inspiron)
Unregister-ScheduledTask -TaskName "PersonalTelemetryHubAgent"  -Confirm:$false
Unregister-ScheduledTask -TaskName "PersonalTelemetryHubServer" -Confirm:$false
```

---

## 6B. Privacy Controls: Pause File & Ignored Apps List

### Pause & Resume Collection Without Stopping the Agent
While `%LOCALAPPDATA%\PersonalTelemetryHub\agent.pause` (or `--pause-file <path>`) exists, `telemetry-agent` closes any open session (`closed_reason: "pause"`), emits `agent_stop` (`reason: "paused"`), and stops sampling apps/CPU/processes until the file is deleted:
```powershell
# Pause all laptop collection immediately (shown in coverage as its own "paused" category)
New-Item -ItemType File -Path "$env:LOCALAPPDATA\PersonalTelemetryHub\agent.pause" -Force | Out-Null

# Resume collection (emits agent_start with reason "resumed")
Remove-Item -Force -ErrorAction SilentlyContinue "$env:LOCALAPPDATA\PersonalTelemetryHub\agent.pause"
```

### Ignored Apps List (`"(private)"` or Omitted)
Create `%LOCALAPPDATA%\PersonalTelemetryHub\ignore-apps.txt` (reloaded automatically on edit without restarting the task; lines starting with `#` are ignored):
```text
# Redact sensitive apps in app_focus and system_sample.top_processes
KeePassXC.exe
Bitwarden.exe
```
- **Default (`--ignore-mode private`):** stores ignored executables as `"(private)"` in both `app_focus` and `top_processes`, keeping active time tracked without naming the app.
- **Complete omission (`--ignore-mode omit` or `TELEMETRY_IGNORE_MODE=omit`):** records no `app_focus` event for ignored apps and strips them from `top_processes`.
- You can also pass comma-separated names via `--ignore-apps` (`TELEMETRY_IGNORE_APPS`).
- Note: `slowdown` detection is automatically suppressed for **60 seconds** after a `resume` event so wake CPU spikes are not mislabeled as slowdowns.

### Purging or Redacting an App Already in History (`purge-app`)
To redact (or delete) an app already stored in the database across both `events`, `raw_events`, and `event_rollups`:
```powershell
$srv = "$env:LOCALAPPDATA\PersonalTelemetryHub\bin\telemetry-server.exe"
$db  = "$env:LOCALAPPDATA\PersonalTelemetryHub\telemetry.db"

# 1. Preview exact row counts without modifying telemetry.db
& $srv --db-path $db purge-app KeePassXC.exe --dry-run

# 2. Redact matching references to "(private)" (default, keeps durations intact)
& $srv --db-path $db purge-app KeePassXC.exe

# Or permanently delete matching app_focus rows and strip from top_processes:
# & $srv --db-path $db purge-app KeePassXC.exe --delete
```
> [!WARNING]
> `purge-app` only updates your live `telemetry.db`. **Existing backups (`restic` snapshots and any `telemetry-snapshot.db` staging copies) still contain the unpurged app data** until older snapshots expire/prune or you recreate the backup repository from the purged DB.

---

## 7. Inspecting Logs & Cleaning Up Old Trial Files
Logs automatically rotate at **5 MB** (keeping **3** archives: `.log.1`–`.log.3`):
- Server log: `Get-Content "$env:LOCALAPPDATA\PersonalTelemetryHub\telemetry-server.log" -Wait -Tail 30`
- Agent log:  `Get-Content "$env:LOCALAPPDATA\PersonalTelemetryHub\telemetry-agent.log" -Wait -Tail 30`
- Local buffer DB: `%LOCALAPPDATA%\PersonalTelemetryHub\agent-buffer.db` (includes `quarantine` table).

### Clean Up Old Phase 0–3 Trial Artifacts
Once the production `%LOCALAPPDATA%\PersonalTelemetryHub\telemetry.db` setup is running cleanly, delete leftover dev/trial SQLite files:
```powershell
cd "C:\Nirmal\Personal Pro"
Remove-Item -Force -ErrorAction SilentlyContinue .\telemetry-dev.db*
Remove-Item -Force -ErrorAction SilentlyContinue .\telemetry-agent-trial.db*
Remove-Item -Force -ErrorAction SilentlyContinue "$env:LOCALAPPDATA\PersonalTelemetryHub\agent-trial-buffer.db*"
```
*(If you created local backup test folders such as `.\backup-staging`, `.\restic-test-repo`, or `.\restore-test`, remove those too.)*
