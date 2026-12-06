# Windows Server & Laptop Agent Setup (`telemetry-server` + `telemetry-agent`)

This guide installs release builds of both `telemetry-server` and `telemetry-agent` into `%LOCALAPPDATA%\PersonalTelemetryHub\bin`, stores secrets in user-restricted files outside the git repository, and registers both Windows Task Scheduler tasks (`At log on`, normal privileges).

> [!NOTE]
> Running `At log on` with `-LogonType Interactive` ("Run only when user is logged on") lets the agent read your foreground executable and idle time without Session 0 isolation, while keeping both tasks running with normal user privileges.

---

## 1. Clean Up Trial Artifacts First
If you ran the Phase 3 trial against `telemetry-agent-trial.db`, clean up the test data and revoke the trial token first:
```powershell
cd "C:\Nirmal\Personal Pro"
.\target\debug\telemetry-server.exe --db-path .\telemetry-agent-trial.db device revoke g15-agent-test
Remove-Item -Force -ErrorAction SilentlyContinue .\telemetry-agent-trial.db*
Remove-Item -Force -ErrorAction SilentlyContinue "$env:LOCALAPPDATA\PersonalTelemetryHub\agent-trial-buffer.db*"
```

---

## 2. Install Release Binaries into `%LOCALAPPDATA%\PersonalTelemetryHub\bin`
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

## 3. Create Restricted `server.env` and `agent-token` (Outside the Repo)

### A. Server config file (`%LOCALAPPDATA%\PersonalTelemetryHub\server.env`)
Back up your existing `.\telemetry-dev.db` first if needed, move/place your real DB in `%LOCALAPPDATA%\PersonalTelemetryHub\telemetry.db` (or keep your chosen path), and create `server.env` (never in git, never inside task arguments):
```powershell
$dataDir = "$env:LOCALAPPDATA\PersonalTelemetryHub"
New-Item -ItemType Directory -Force -Path $dataDir | Out-Null

$tsIp = (& "C:\Program Files\Tailscale\tailscale.exe" ip -4).Trim()
$lbUser = "Nirmal21"
$lbContact = Read-Host "Enter real contact email or private/public URL for User-Agent"
$lbSec = Read-Host "Paste ListenBrainz token" -AsSecureString
$lbToken = [Runtime.InteropServices.Marshal]::PtrToStringAuto(
    [Runtime.InteropServices.Marshal]::SecureStringToBSTR($lbSec)
)

@"
TELEMETRY_DB_PATH=$dataDir\telemetry.db
TELEMETRY_BIND=${tsIp}:8080
TELEMETRY_SERVER_LOG=$dataDir\telemetry-server.log
LISTENBRAINZ_USER=$lbUser
LISTENBRAINZ_TOKEN=$lbToken
LISTENBRAINZ_CONTACT=$lbContact
"@ | Set-Content -Path "$dataDir\server.env" -Encoding UTF8

Remove-Variable lbSec, lbToken
icacls "$dataDir\server.env" /inheritance:r /grant:r "$($env:USERNAME):(R,W)"
```
*(When the server starts before Tailscale finishes initializing after a reboot, `telemetry-server` automatically retries binding `TELEMETRY_BIND` every 3 seconds until the Tailscale interface comes up.)*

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

---

## 4. Register Both Scheduled Tasks (Review Before Running)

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
    -Description "Personal Telemetry Hub server (reads server.env, retries Tailscale bind)"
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
    -Description "Personal Telemetry Hub G15 background collector"
```

---

## 5. Updating Installed Binaries Later
Whenever you pull or build new changes, run [update-windows.ps1](file:///c:/Nirmal/Personal%20Pro/scripts/update-windows.ps1):
```powershell
cd "C:\Nirmal\Personal Pro"
.\scripts\update-windows.ps1
```
It builds release binaries for both crates, stops both scheduled tasks, waits for `telemetry-agent` and `telemetry-server` to exit, copies the new `.exe` files into `%LOCALAPPDATA%\PersonalTelemetryHub\bin`, and starts both tasks again.

---

## 6. Inspecting Logs
- Server log: `Get-Content "$env:LOCALAPPDATA\PersonalTelemetryHub\telemetry-server.log" -Wait -Tail 30`
- Agent log:  `Get-Content "$env:LOCALAPPDATA\PersonalTelemetryHub\telemetry-agent.log" -Wait -Tail 30`
- Local buffer DB: `%LOCALAPPDATA%\PersonalTelemetryHub\agent-buffer.db` (includes `quarantine` table).
