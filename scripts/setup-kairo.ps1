<#
.SYNOPSIS
    Zero-to-running Windows bootstrapper for Kairo (Personal Telemetry Hub).
.DESCRIPTION
    Installs telemetry-server.exe and telemetry-agent.exe into %LOCALAPPDATA%\PersonalTelemetryHub\bin,
    initializes server.env and owner password, registers the local laptop agent, and creates
    Windows Scheduled Tasks for Server, Agent, and optional daily Backup.
#>
[CmdletBinding()]
param(
    [string]$BinSourceDir = "",
    [string]$BindAddr = "127.0.0.1:8080",
    [string]$DeviceName = $env:COMPUTERNAME,
    [int]$AutoPruneDays = 30,
    [switch]$SkipTasks
)

$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
$dataDir  = Join-Path $env:LOCALAPPDATA "PersonalTelemetryHub"
$binDir   = Join-Path $dataDir "bin"
$serverEnv = Join-Path $dataDir "server.env"
$agentEnv  = Join-Path $dataDir "agent.env"
$tokenFile = Join-Path $dataDir "agent-token.txt"
$dbPath    = Join-Path $dataDir "telemetry.db"

New-Item -ItemType Directory -Force -Path $dataDir, $binDir | Out-Null

if ([string]::IsNullOrWhiteSpace($BinSourceDir)) {
    $releaseDir = Join-Path $repoRoot "target\release"
    if (-not (Test-Path (Join-Path $releaseDir "telemetry-server.exe")) -or -not (Test-Path (Join-Path $releaseDir "telemetry-agent.exe"))) {
        Write-Host "Building release binaries (telemetry-server, telemetry-agent)..."
        Push-Location $repoRoot
        try {
            & cargo build --release -p telemetry-server -p telemetry-agent
            if ($LASTEXITCODE -ne 0) { throw "cargo build failed (exit $LASTEXITCODE)" }
        } finally {
            Pop-Location
        }
    }
    $BinSourceDir = $releaseDir
}

$serverSrc = Join-Path $BinSourceDir "telemetry-server.exe"
$agentSrc  = Join-Path $BinSourceDir "telemetry-agent.exe"
if (-not (Test-Path $serverSrc) -or -not (Test-Path $agentSrc)) {
    throw "Could not find telemetry-server.exe and telemetry-agent.exe in '$BinSourceDir'."
}

Copy-Item -Path $serverSrc -Destination (Join-Path $binDir "telemetry-server.exe") -Force
Copy-Item -Path $agentSrc  -Destination (Join-Path $binDir "telemetry-agent.exe")  -Force
$serverExe = Join-Path $binDir "telemetry-server.exe"
$agentExe  = Join-Path $binDir "telemetry-agent.exe"

if (-not (Test-Path $serverEnv)) {
    @(
        "TELEMETRY_BIND_ADDR=$BindAddr"
        "TELEMETRY_DB_PATH=$dbPath"
        "KAIRO_AUTO_PRUNE_DAYS=$AutoPruneDays"
    ) | Set-Content -Path $serverEnv -Encoding UTF8
    Write-Host "Created $serverEnv"
} else {
    Write-Host "Keeping existing $serverEnv"
}

Write-Host ""
$setPw = Read-Host "Set or update owner dashboard password now? (Y/n)"
if ($setPw -notin @("n", "N", "no", "NO")) {
    & $serverExe --db-path $dbPath --env-file $serverEnv set-password
    if ($LASTEXITCODE -ne 0) { throw "set-password failed (exit $LASTEXITCODE)" }
}

if (-not (Test-Path $tokenFile)) {
    Write-Host "Registering local laptop '$DeviceName'..."
    $regOut = & $serverExe --db-path $dbPath register-device --name $DeviceName --kind laptop
    if ($LASTEXITCODE -ne 0) { throw "register-device failed (exit $LASTEXITCODE)" }
    $tokenLine = $regOut | Where-Object { $_ -match "pth_[0-9a-f]+" } | Select-Object -First 1
    if ($tokenLine -match "(pth_[0-9a-f]+)") {
        Set-Content -Path $tokenFile -Value $Matches[1] -NoNewline -Encoding ASCII
        Write-Host "Saved laptop bearer token to $tokenFile"
    } else {
        Write-Warning "Could not parse bearer token from register-device output; save it manually to $tokenFile."
    }
}

if (-not (Test-Path $agentEnv)) {
    @(
        "TELEMETRY_SERVER_URL=http://$BindAddr"
        "TELEMETRY_AGENT_TOKEN_FILE=$tokenFile"
    ) | Set-Content -Path $agentEnv -Encoding UTF8
    Write-Host "Created $agentEnv"
}

if (-not $SkipTasks) {
    $trigger = New-ScheduledTaskTrigger -AtLogOn -User $env:USERNAME
    $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -RestartCount 3 -RestartInterval (New-TimeSpan -Minutes 1)

    $serverAction = New-ScheduledTaskAction -Execute $serverExe -Argument "--env-file `"$serverEnv`"" -WorkingDirectory $dataDir
    Register-ScheduledTask -TaskName "PersonalTelemetryHubServer" -Action $serverAction -Trigger $trigger -Settings $settings -Force | Out-Null

    $agentAction = New-ScheduledTaskAction -Execute $agentExe -Argument "--env-file `"$agentEnv`"" -WorkingDirectory $dataDir
    Register-ScheduledTask -TaskName "PersonalTelemetryHubAgent" -Action $agentAction -Trigger $trigger -Settings $settings -Force | Out-Null

    $backupScript = Join-Path $PSScriptRoot "backup-windows.ps1"
    if (Test-Path $backupScript) {
        $backupTrigger = New-ScheduledTaskTrigger -Daily -At 3:30am
        $backupAction = New-ScheduledTaskAction -Execute "powershell.exe" -Argument "-NoProfile -ExecutionPolicy Bypass -File `"$backupScript`""
        Register-ScheduledTask -TaskName "PersonalTelemetryHubBackup" -Action $backupAction -Trigger $backupTrigger -Settings $settings -Force | Out-Null
    }

    Start-ScheduledTask -TaskName "PersonalTelemetryHubServer"
    Start-ScheduledTask -TaskName "PersonalTelemetryHubAgent"
    Write-Host "Scheduled tasks registered and started."
}

$tsIp = ""
try {
    $tsIp = (& tailscale ip -4 2>$null | Select-Object -First 1).Trim()
} catch {}

Write-Host ""
Write-Host "Kairo setup complete!"
Write-Host "  Local URL: http://$BindAddr"
if ($tsIp) {
    $port = ($BindAddr -split ":")[-1]
    Write-Host "  Tailscale URL (if bound to 0.0.0.0 or Tailscale IP): http://${tsIp}:${port}"
}
Write-Host "  Open Settings -> Devices -> Add Device to pair your Android phone via QR code."
