# Build release binaries, gracefully stop agent (so agent_stop flushes before
# server exits) then server via stop-files, copy executables to
# %LOCALAPPDATA%\PersonalTelemetryHub\bin, and restart both scheduled tasks.
$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
$dataDir  = Join-Path $env:LOCALAPPDATA "PersonalTelemetryHub"
$binDir   = Join-Path $dataDir "bin"
$agentStop  = Join-Path $dataDir "agent.stop"
$serverStop = Join-Path $dataDir "server.stop"

New-Item -ItemType Directory -Force -Path $dataDir, $binDir | Out-Null

function Stop-Gracefully {
    param(
        [string]$ProcessName,
        [string]$TaskName,
        [string]$StopFilePath,
        [int]$TimeoutSeconds = 8
    )

    $running = Get-Process -Name $ProcessName -ErrorAction SilentlyContinue
    if ($running) {
        Write-Host "Requesting graceful stop for $ProcessName via $StopFilePath..."
        New-Item -ItemType File -Path $StopFilePath -Force | Out-Null

        $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
        while ((Get-Date) -lt $deadline) {
            if (-not (Get-Process -Name $ProcessName -ErrorAction SilentlyContinue)) {
                Write-Host "$ProcessName exited gracefully."
                return
            }
            Start-Sleep -Milliseconds 250
        }

        Write-Warning "$ProcessName did not exit within ${TimeoutSeconds}s; falling back to Stop-ScheduledTask / Stop-Process."
        if (Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue) {
            Stop-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue
            Start-Sleep -Milliseconds 500
        }
        Get-Process -Name $ProcessName -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
        for ($w = 0; $w -lt 20; $w++) {
            if (-not (Get-Process -Name $ProcessName -ErrorAction SilentlyContinue)) { break }
            Start-Sleep -Milliseconds 250
        }
        Start-Sleep -Milliseconds 400
    }
    elseif (Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue) {
        Stop-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue
    }
}

function Set-NormalTaskPriority {
    param([string]$TaskName)
    $existing = Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue
    if (-not $existing) { return }
    [xml]$xml = Export-ScheduledTask -TaskName $TaskName
    $ns = $xml.DocumentElement.NamespaceURI
    $settings = $xml.Task.Settings
    $prio = $settings.SelectSingleNode("*[local-name()='Priority']")
    if (-not $prio) {
        $prio = $xml.CreateElement("Priority", $ns)
        $settings.AppendChild($prio) | Out-Null
    }
    if ($prio.InnerText -ne "4") {
        $prio.InnerText = "4"
        Register-ScheduledTask -TaskName $TaskName -Xml $xml.OuterXml -Force | Out-Null
        Write-Host "Updated $TaskName priority to Normal (4)."
    }
}

Push-Location $repoRoot
try {
    $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
    Write-Host "Building release binaries (telemetry-server, telemetry-agent)..."
    cargo build --release -p telemetry-server -p telemetry-agent
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build --release failed with exit code $LASTEXITCODE"
    }

    # Stop agent FIRST while server is still up so agent_stop flushes cleanly to the hub.
    Stop-Gracefully -ProcessName "telemetry-agent"  -TaskName "PersonalTelemetryHubAgent"  -StopFilePath $agentStop
    Stop-Gracefully -ProcessName "telemetry-server" -TaskName "PersonalTelemetryHubServer" -StopFilePath $serverStop

    $agentLog = Join-Path $dataDir "telemetry-agent.log"
    if (Test-Path $agentLog) {
        $tail = Get-Content $agentLog -Tail 10 | Out-String
        if ($tail -match "agent_stop|shutdown") {
            Write-Host "Verified shutdown / agent_stop entry in $agentLog."
        }
    }

    Remove-Item -Force -ErrorAction SilentlyContinue $agentStop, $serverStop

    Copy-Item ".\target\release\telemetry-server.exe" (Join-Path $binDir "telemetry-server.exe") -Force
    Copy-Item ".\target\release\telemetry-agent.exe"  (Join-Path $binDir "telemetry-agent.exe")  -Force
    Write-Host "Copied release binaries to $binDir"

    foreach ($task in @("PersonalTelemetryHubServer", "PersonalTelemetryHubAgent")) {
        $existing = Get-ScheduledTask -TaskName $task -ErrorAction SilentlyContinue
        if ($existing) {
            Set-NormalTaskPriority -TaskName $task
            Write-Host "Starting scheduled task $task..."
            Start-ScheduledTask -TaskName $task
        } else {
            Write-Host "Task $task is not registered yet; skipping start."
        }
    }
}
finally {
    Remove-Item -Force -ErrorAction SilentlyContinue $agentStop, $serverStop
    Pop-Location
}
