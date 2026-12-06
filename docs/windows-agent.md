# Windows Laptop Agent (`telemetry-agent`) Setup

This guide covers running `telemetry-agent` permanently on your G15 via **Windows Task Scheduler** (`At log on` in your interactive user session, **not** a Session 0 Windows Service, so foreground executable and idle-time APIs work while hiding the console window via `windows_subsystem = "windows"`).

> [!NOTE]
> Running `At log on` means the agent collects telemetry only while you are logged into Windows.

---

## 1. Clean Up Trial Artifacts First
If you ran the Phase 3 trial against `telemetry-agent-trial.db`, clean up the test data and revoke the trial token before registering your real G15 device:
```powershell
cd "C:\Nirmal\Personal Pro"
.\target\debug\telemetry-server.exe --db-path .\telemetry-agent-trial.db device revoke g15-agent-test
Remove-Item -Force -ErrorAction SilentlyContinue .\telemetry-agent-trial.db*
Remove-Item -Force -ErrorAction SilentlyContinue "$env:LOCALAPPDATA\PersonalTelemetryHub\agent-trial-buffer.db*"
```

---

## 2. Build Release Agent & Store Token Privately
1. Build the release binary (hides the console window; use `--console` if debugging manually):
   ```powershell
   cd "C:\Nirmal\Personal Pro"
   cargo build -p telemetry-agent --release
   ```
2. Register your real G15 device on your server DB (`telemetry-dev.db` for now, or `/var/lib/telemetry-hub/telemetry.db` once migrated to the Inspiron):
   ```powershell
   .\target\debug\telemetry-server.exe --db-path .\telemetry-dev.db device add g15-windows --kind laptop
   ```
3. Store the printed `pth_...` token in a user-private file outside the repository (never inside git, and never pass `--token` on command-line arguments):
   ```powershell
   New-Item -ItemType Directory -Force -Path "$env:LOCALAPPDATA\PersonalTelemetryHub" | Out-Null
   $tok = Read-Host "Paste real g15-windows token" -AsSecureString | ForEach-Object { [Runtime.InteropServices.Marshal]::PtrToStringAuto([Runtime.InteropServices.Marshal]::SecureStringToBSTR($_)) }
   Set-Content -Path "$env:LOCALAPPDATA\PersonalTelemetryHub\agent-token" -Value $tok -NoNewline
   Remove-Variable tok
   ```
   Restrict permissions on the token file strictly to your user account:
   ```powershell
   icacls "$env:LOCALAPPDATA\PersonalTelemetryHub\agent-token" /inheritance:r /grant:r "$($env:USERNAME):(R,W)"
   ```

---

## 3. Register the Scheduled Task (Review Before Running)
The command below registers `telemetry-agent.exe` to start at log on, disables Task Scheduler's default **"stop on battery"** and **"3-day execution limit"**, and enables **"restart on failure"**:

```powershell
$tsIp = (& "C:\Program Files\Tailscale\tailscale.exe" ip -4).Trim()
$exe = "C:\Nirmal\Personal Pro\target\release\telemetry-agent.exe"
$tokenFile = "$env:LOCALAPPDATA\PersonalTelemetryHub\agent-token"

$action = New-ScheduledTaskAction `
    -Execute $exe `
    -Argument "--server-url http://${tsIp}:8080 --token-file `"$tokenFile`"" `
    -WorkingDirectory "$env:LOCALAPPDATA\PersonalTelemetryHub"

$trigger = New-ScheduledTaskTrigger -AtLogOn -User $env:USERNAME

$settings = New-ScheduledTaskSettingsSet `
    -AllowStartIfOnBatteries `
    -DontStopIfGoingOnBatteries `
    -ExecutionTimeLimit ([TimeSpan]::Zero) `
    -RestartCount 3 `
    -RestartInterval (New-TimeSpan -Minutes 1) `
    -MultipleInstances IgnoreNew

Register-ScheduledTask `
    -TaskName "PersonalTelemetryHubAgent" `
    -Action $action `
    -Trigger $trigger `
    -Settings $settings `
    -Description "Personal Telemetry Hub G15 background collector"
```

---

## 4. Verify & Inspect Logs
- Start immediately without logging off:
  ```powershell
  Start-ScheduledTask -TaskName "PersonalTelemetryHubAgent"
  ```
- Tail the agent log (outside the repo):
  ```powershell
  Get-Content "$env:LOCALAPPDATA\PersonalTelemetryHub\telemetry-agent.log" -Wait -Tail 30
  ```
- Inspect what the agent would send without uploading:
  ```powershell
  .\target\release\telemetry-agent.exe --dry-run --console --max-ticks 3
  ```
- Buffer DB location: `%LOCALAPPDATA%\PersonalTelemetryHub\agent-buffer.db` (includes `quarantine` table for any HTTP `400` rejections).
