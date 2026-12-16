<#
.SYNOPSIS
Creates a WAL-safe SQLite snapshot of Kairo and backs it up via restic.
With -Verify, verifies restic repository integrity and tests restoring + verifying the latest snapshot.

.DESCRIPTION
Reads private configuration from %LOCALAPPDATA%\PersonalTelemetryHub\backup.env:
  RESTIC_REPOSITORY=<external drive or encrypted cloud-synced folder>
  RESTIC_PASSWORD_FILE=%LOCALAPPDATA%\PersonalTelemetryHub\restic-password
  TELEMETRY_DB_PATH=%LOCALAPPDATA%\PersonalTelemetryHub\telemetry.db   (optional)
  BACKUP_STAGING_DIR=%LOCALAPPDATA%\PersonalTelemetryHub\backups       (optional)
  RESTIC_EXE=%LOCALAPPDATA%\Programs\restic\restic.exe                 (optional)
  BACKUP_KEEP_DAILY=14                                                 (optional)
  BACKUP_KEEP_WEEKLY=8                                                 (optional)
  BACKUP_KEEP_MONTHLY=6                                                (optional)
#>
[CmdletBinding()]
param(
    [switch]$Verify,
    [string]$ConfigFile = (Join-Path (Join-Path $env:LOCALAPPDATA "PersonalTelemetryHub") "backup.env")
)

$ErrorActionPreference = "Stop"

$dataDir   = Join-Path $env:LOCALAPPDATA "PersonalTelemetryHub"
$binDir    = Join-Path $dataDir "bin"
$serverExe = Join-Path $binDir "telemetry-server.exe"
$logFile   = Join-Path $dataDir "telemetry-backup.log"

New-Item -ItemType Directory -Force -Path $dataDir | Out-Null

function Rotate-LogIfNeeded {
    param([string]$Path, [long]$MaxBytes = 5242880, [int]$Keep = 3)
    if (Test-Path $Path) {
        $len = (Get-Item $Path).Length
        if ($len -ge $MaxBytes) {
            $oldest = "$Path.$Keep"
            if (Test-Path $oldest) { Remove-Item $oldest -Force -ErrorAction SilentlyContinue }
            for ($i = $Keep; $i -ge 2; $i--) {
                $src = "$Path.$($i - 1)"
                $dst = "$Path.$i"
                if (Test-Path $src) { Move-Item $src $dst -Force -ErrorAction SilentlyContinue }
            }
            Move-Item $Path "$Path.1" -Force -ErrorAction SilentlyContinue
        }
    }
}

function Write-BackupLog {
    param([string]$Message, [string]$Level = "INFO")
    Rotate-LogIfNeeded -Path $logFile
    $line = "$(Get-Date -Format 'yyyy-MM-ddTHH:mm:ssK') [$Level] $Message"
    Add-Content -Path $logFile -Value $line -Encoding UTF8
    if ($Level -eq "ERROR") {
        Write-Error $line -ErrorAction Continue
    } else {
        Write-Host $line
    }
}

function Write-BackupMarker {
    param(
        [string]$Mode,
        [bool]$Verified,
        [bool]$SecondaryConfigured = $false,
        [bool]$SecondaryOk = $false
    )
    $markerFile = Join-Path $dataDir "last-backup-ok.json"
    $tmpFile = "$markerFile.tmp"
    $payload = @{
        timestamp_utc_ms     = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
        mode                 = $Mode
        verified             = $Verified
        secondary_configured = $SecondaryConfigured
        secondary_ok         = $SecondaryOk
    } | ConvertTo-Json -Compress
    [System.IO.File]::WriteAllText($tmpFile, $payload, [System.Text.UTF8Encoding]::new($false))
    Move-Item -Path $tmpFile -Destination $markerFile -Force
}

function Remove-RestoreVerifyDirectory {
    param([string]$Directory, [string]$StagingDirectory)

    $expected = [System.IO.Path]::GetFullPath((Join-Path $StagingDirectory "restore-verify"))
    $candidate = [System.IO.Path]::GetFullPath($Directory)
    if ($candidate -ne $expected) {
        throw "Refusing to remove unexpected restore verification path: $candidate"
    }
    if (Test-Path -LiteralPath $candidate) {
        # Restic may restore source ACLs that exclude the current user. Reset only this
        # script-owned verification tree before deleting it.
        & icacls.exe $candidate /reset /T /C /Q | Out-Null
        if ($LASTEXITCODE -ne 0) {
            throw "Could not reset ACLs on restore verification directory: $candidate"
        }
        Remove-Item -LiteralPath $candidate -Recurse -Force
    }
}
function Load-EnvConfig {
    param([string]$Path)
    if (-not (Test-Path $Path)) {
        throw "Backup config file not found: $Path. See docs/backup-and-restore.md to create it."
    }
    $cfg = @{}
    foreach ($rawLine in (Get-Content -Path $Path -Encoding UTF8)) {
        $line = $rawLine.TrimStart([char]0xFEFF).Trim()
        if ([string]::IsNullOrWhiteSpace($line) -or $line.StartsWith("#")) { continue }
        $idx = $line.IndexOf("=")
        if ($idx -lt 1) {
            throw "Invalid line in $Path (expected KEY=VALUE): $line"
        }
        $k = $line.Substring(0, $idx).Trim()
        $v = $line.Substring($idx + 1).Trim()
        if ($v.Length -ge 2 -and (($v.StartsWith('"') -and $v.EndsWith('"')) -or ($v.StartsWith("'") -and $v.EndsWith("'")))) {
            $v = $v.Substring(1, $v.Length - 2)
        }
        $cfg[$k] = $v
    }
    return $cfg
}

function Resolve-ResticExe {
    param([hashtable]$Config)
    $candidates = @()
    if ($Config.ContainsKey("RESTIC_EXE") -and $Config["RESTIC_EXE"]) {
        $candidates += $Config["RESTIC_EXE"]
    }
    $cmd = Get-Command restic -ErrorAction SilentlyContinue
    if ($cmd) { $candidates += $cmd.Source }
    $candidates += (Join-Path $env:LOCALAPPDATA "Programs\restic\restic.exe")

    foreach ($c in $candidates) {
        if ($c -and (Test-Path $c)) { return $c }
    }
    throw "restic executable not found. Install restic or set RESTIC_EXE in $ConfigFile."
}

function Invoke-Restic {
    param([string]$Exe, [string[]]$ResticArgs)
    $output = & $Exe @ResticArgs 2>&1
    $code = $LASTEXITCODE
    foreach ($line in $output) {
        Write-BackupLog -Message "restic: $line"
    }
    if ($code -ne 0) {
        throw "restic failed (exit $code): $($ResticArgs -join ' ')"
    }
}

try {
    $cfg = Load-EnvConfig -Path $ConfigFile

    $repo = $cfg["RESTIC_REPOSITORY"]
    $pwFile = $cfg["RESTIC_PASSWORD_FILE"]
    if ([string]::IsNullOrWhiteSpace($repo)) { throw "RESTIC_REPOSITORY missing in $ConfigFile" }
    if ([string]::IsNullOrWhiteSpace($pwFile) -or -not (Test-Path $pwFile)) {
        throw "RESTIC_PASSWORD_FILE missing or unreadable: $pwFile"
    }
    if (-not (Test-Path $serverExe)) {
        throw "telemetry-server.exe not found at $serverExe. Run .\scripts\update-windows.ps1 first."
    }

    $dbPath = if ($cfg["TELEMETRY_DB_PATH"]) { $cfg["TELEMETRY_DB_PATH"] } else { Join-Path $dataDir "telemetry.db" }
    if (-not (Test-Path $dbPath)) {
        throw "Telemetry database not found: $dbPath"
    }

    $stagingDir = if ($cfg["BACKUP_STAGING_DIR"]) { $cfg["BACKUP_STAGING_DIR"] } else { Join-Path $dataDir "backups" }
    New-Item -ItemType Directory -Force -Path $stagingDir | Out-Null

    $resticExe = Resolve-ResticExe -Config $cfg

    $env:RESTIC_REPOSITORY = $repo
    $env:RESTIC_PASSWORD_FILE = $pwFile

    # Verify target drive/root is mounted before invoking restic (helpful for removable drives).
    $qualifier = Split-Path -Path $repo -Qualifier -ErrorAction SilentlyContinue
    if ($qualifier -and -not (Test-Path "$qualifier\")) {
        throw "Backup destination drive '$qualifier' is not mounted/connected."
    }
    if (-not (Test-Path $repo)) {
        throw "Restic repository path '$repo' does not exist or has not been initialized with 'restic init'."
    }

    $secondaryRepo = if ($cfg["RESTIC_SECONDARY_REPO"]) { $cfg["RESTIC_SECONDARY_REPO"].Trim() } else { "" }
    $secondaryConfigured = -not [string]::IsNullOrWhiteSpace($secondaryRepo)

    if ($Verify) {
        Write-BackupLog "Starting weekly integrity verify for restic repository '$repo'..."
        Invoke-Restic -Exe $resticExe -ResticArgs @("check", "--read-data-subset=10%")

        $restoreDir = Join-Path $stagingDir "restore-verify"
        Remove-RestoreVerifyDirectory -Directory $restoreDir -StagingDirectory $stagingDir
        New-Item -ItemType Directory -Force -Path $restoreDir | Out-Null

        try {
            Invoke-Restic -Exe $resticExe -ResticArgs @("restore", "latest", "--target", $restoreDir)
            $restoredDb = Get-ChildItem -Path $restoreDir -Recurse -Filter "telemetry-snapshot.db" |
                Select-Object -First 1 -ExpandProperty FullName
            if (-not $restoredDb) {
                throw "Restored snapshot did not contain telemetry-snapshot.db"
            }

            $verifyOut = & $serverExe --db-path $restoredDb verify 2>&1
            $vCode = $LASTEXITCODE
            foreach ($line in $verifyOut) { Write-BackupLog "verify: $line" }
            if ($vCode -ne 0) {
                throw "telemetry-server verify failed on restored DB (exit $vCode)"
            }
            Write-BackupLog "Weekly backup restore & integrity verification PASSED."
            $prevSecondaryOk = $false
            $markerPath = Join-Path $dataDir "last-backup-ok.json"
            if ($secondaryConfigured -and (Test-Path $markerPath)) {
                try {
                    $prev = Get-Content -Path $markerPath -Raw | ConvertFrom-Json
                    $prevSecondaryOk = [bool]$prev.secondary_ok
                } catch {}
            }
            Write-BackupMarker -Mode "verify" -Verified $true -SecondaryConfigured $secondaryConfigured -SecondaryOk $prevSecondaryOk
        }
        finally {
            Remove-RestoreVerifyDirectory -Directory $restoreDir -StagingDirectory $stagingDir
        }
    }
    else {
        $snapshotPath = Join-Path $stagingDir "telemetry-snapshot.db"
        Write-BackupLog "Creating WAL-safe SQLite snapshot from '$dbPath'..."
        $snapOut = & $serverExe --db-path $dbPath backup --out $snapshotPath --overwrite 2>&1
        $sCode = $LASTEXITCODE
        foreach ($line in $snapOut) { Write-BackupLog "server: $line" }
        if ($sCode -ne 0) {
            throw "telemetry-server backup failed (exit $sCode)"
        }

        Write-BackupLog "Backing up snapshot to restic repository '$repo'..."
        # Store this single-file snapshot with a flat path so restore verification never has to
        # recreate and reset ACL/timestamps on protected C:\Users parent directories.
        Invoke-Restic -Exe $resticExe -ResticArgs @(
            "backup", "--stdin-from-command", "--stdin-filename", "telemetry-snapshot.db",
            "--tag", "telemetry-hub", "--", "cmd.exe", "/c", "type", $snapshotPath
        )

        $keepDaily   = if ($cfg["BACKUP_KEEP_DAILY"])   { $cfg["BACKUP_KEEP_DAILY"] }   else { "14" }
        $keepWeekly  = if ($cfg["BACKUP_KEEP_WEEKLY"])  { $cfg["BACKUP_KEEP_WEEKLY"] }  else { "8" }
        $keepMonthly = if ($cfg["BACKUP_KEEP_MONTHLY"]) { $cfg["BACKUP_KEEP_MONTHLY"] } else { "6" }
        Write-BackupLog "Applying retention policy (daily=$keepDaily, weekly=$keepWeekly, monthly=$keepMonthly)..."
        Invoke-Restic -Exe $resticExe -ResticArgs @(
            "forget", "--tag", "telemetry-hub",
            "--keep-daily", $keepDaily,
            "--keep-weekly", $keepWeekly,
            "--keep-monthly", $keepMonthly,
            "--prune"
        )
        Write-BackupLog "Daily backup completed successfully."
        $secondaryOk = $false
        if ($secondaryConfigured) {
            $secondaryPwFile = if ($cfg["RESTIC_SECONDARY_PASSWORD_FILE"] -and -not [string]::IsNullOrWhiteSpace($cfg["RESTIC_SECONDARY_PASSWORD_FILE"])) {
                $cfg["RESTIC_SECONDARY_PASSWORD_FILE"].Trim()
            } else {
                $pwFile
            }
            try {
                if ($secondaryRepo -match "^[A-Za-z]:[\\/]" -or $secondaryRepo -match "^\\\\") {
                    $secQualifier = Split-Path -Path $secondaryRepo -Qualifier -ErrorAction SilentlyContinue
                    if ($secQualifier -and -not (Test-Path "$secQualifier\")) {
                        throw "Secondary backup destination drive '$secQualifier' is not mounted/connected."
                    }
                    if (-not (Test-Path $secondaryRepo)) {
                        throw "Secondary restic repository path '$secondaryRepo' does not exist or has not been initialized."
                    }
                }
                $env:RESTIC_REPOSITORY = $secondaryRepo
                $env:RESTIC_PASSWORD_FILE = $secondaryPwFile
                Write-BackupLog "Backing up snapshot to secondary off-drive restic repository '$secondaryRepo'..."
                Invoke-Restic -Exe $resticExe -ResticArgs @(
                    "backup", "--stdin-from-command", "--stdin-filename", "telemetry-snapshot.db",
                    "--tag", "telemetry-hub", "--", "cmd.exe", "/c", "type", $snapshotPath
                )
                Invoke-Restic -Exe $resticExe -ResticArgs @(
                    "forget", "--tag", "telemetry-hub",
                    "--keep-daily", $keepDaily,
                    "--keep-weekly", $keepWeekly,
                    "--keep-monthly", $keepMonthly,
                    "--prune"
                )
                $secondaryOk = $true
                Write-BackupLog "Secondary off-drive backup completed successfully."
            }
            catch {
                Write-BackupLog -Message "Secondary off-drive backup failed (primary C: backup succeeded): $($_.Exception.Message)" -Level "WARN"
            }
            finally {
                $env:RESTIC_REPOSITORY = $repo
                $env:RESTIC_PASSWORD_FILE = $pwFile
            }
        }
        Write-BackupMarker -Mode "daily" -Verified $false -SecondaryConfigured $secondaryConfigured -SecondaryOk $secondaryOk
        try {
            Remove-Item -LiteralPath $snapshotPath -Force -ErrorAction Stop
            Write-BackupLog "Removed the plaintext staging snapshot after the encrypted backup completed."
        } catch {
            Write-BackupLog -Message "Could not remove plaintext staging snapshot: $($_.Exception.Message)" -Level "WARN"
        }
    }
}
catch {
    Write-BackupLog -Message $_.Exception.Message -Level "ERROR"
    exit 1
}
finally {
    Remove-Item Env:RESTIC_REPOSITORY -ErrorAction SilentlyContinue
    Remove-Item Env:RESTIC_PASSWORD_FILE -ErrorAction SilentlyContinue
}
