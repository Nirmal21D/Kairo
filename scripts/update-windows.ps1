# Build release binaries, stop both scheduled tasks, copy executables to
# %LOCALAPPDATA%\PersonalTelemetryHub\bin, and restart both tasks.
$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
$binDir = Join-Path $env:LOCALAPPDATA "PersonalTelemetryHub\bin"
New-Item -ItemType Directory -Force -Path $binDir | Out-Null

Push-Location $repoRoot
try {
    $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
    Write-Host "Building release binaries (telemetry-server, telemetry-agent)..."
    cargo build --release -p telemetry-server -p telemetry-agent
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build --release failed with exit code $LASTEXITCODE"
    }

    foreach ($task in @("PersonalTelemetryHubAgent", "PersonalTelemetryHubServer")) {
        $existing = Get-ScheduledTask -TaskName $task -ErrorAction SilentlyContinue
        if ($existing) {
            Write-Host "Stopping scheduled task $task..."
            Stop-ScheduledTask -TaskName $task -ErrorAction SilentlyContinue
        }
    }

    # Wait briefly for processes to exit cleanly so .exe files are unlocked before copying.
    for ($i = 0; $i -lt 20; $i++) {
        $running = Get-Process -Name "telemetry-agent", "telemetry-server" -ErrorAction SilentlyContinue
        if (-not $running) { break }
        Start-Sleep -Milliseconds 250
    }
    Get-Process -Name "telemetry-agent", "telemetry-server" -ErrorAction SilentlyContinue | Stop-Process -Force

    Copy-Item ".\target\release\telemetry-server.exe" (Join-Path $binDir "telemetry-server.exe") -Force
    Copy-Item ".\target\release\telemetry-agent.exe" (Join-Path $binDir "telemetry-agent.exe") -Force
    Write-Host "Copied release binaries to $binDir"

    foreach ($task in @("PersonalTelemetryHubServer", "PersonalTelemetryHubAgent")) {
        $existing = Get-ScheduledTask -TaskName $task -ErrorAction SilentlyContinue
        if ($existing) {
            Write-Host "Starting scheduled task $task..."
            Start-ScheduledTask -TaskName $task
        } else {
            Write-Host "Task $task is not registered yet; skipping start."
        }
    }
}
finally {
    Pop-Location
}
