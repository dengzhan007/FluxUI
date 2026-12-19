<#
.SYNOPSIS
    Pull the latest successful CI artifact (fluxui-pocket-ais), push it to Pocket AIS via ADB, verify checksum, and sync.

.DESCRIPTION
    Automates deploying the latest successful GitHub Actions `ci.yml` build of `fluxui-pocket-ais`
    to a connected Pocket AIS device over ADB.
    Never writes to /dev/mmcblk0; deploys strictly to the SD card target directory.

.PARAMETER Branch
    Optional git branch to filter CI runs. If omitted, queries the latest successful run across all branches.

.PARAMETER RunId
    Optional specific GitHub Actions run ID to download instead of querying the latest successful run.

.PARAMETER TargetDir
    Destination directory on the Pocket AIS device. Defaults to "/mnt/sdcard/Frontends/fluxui".

.PARAMETER ArtifactName
    GitHub Actions artifact name. Defaults to "fluxui-pocket-ais".

.PARAMETER NoReboot
    Do not reboot the device after syncing.

.EXAMPLE
    .\tools\adb-update.ps1
    .\tools\adb-update.ps1 -Branch feat/my-branch
    .\tools\adb-update.ps1 -RunId 123456789 -TargetDir /mnt/sdcard/.baseos/packages/fluxui
#>

[CmdletBinding()]
param(
    [string]$Branch = "",
    [string]$RunId = "",
    [string]$TargetDir = "/mnt/sdcard/Frontends/fluxui",
    [string]$ArtifactName = "fluxui-pocket-ais",
    [string]$Repo = "",
    [switch]$NoReboot
)

$ErrorActionPreference = "Stop"

function Resolve-Tool([string]$Name, [string[]]$FallbackPaths = @(), [string]$InstallHint = "") {
    $cmd = Get-Command $Name -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    foreach ($p in $FallbackPaths) {
        if ($p -and (Test-Path $p)) { return $p }
    }
    $msg = "Required command '$Name' was not found in PATH."
    if ($InstallHint) { $msg += " $InstallHint" }
    throw $msg
}

function Invoke-WithRetry([scriptblock]$Action, [int]$MaxAttempts = 3, [int]$DelaySeconds = 2) {
    for ($attempt = 1; $attempt -le $MaxAttempts; $attempt++) {
        $result = & $Action
        if ($LASTEXITCODE -eq 0) {
            return $result
        }
        if ($attempt -lt $MaxAttempts) {
            Write-Host "      Command failed (attempt $attempt/$MaxAttempts), retrying in ${DelaySeconds}s..." -ForegroundColor Yellow
            Start-Sleep -Seconds $DelaySeconds
        }
    }
    throw "Command failed after $MaxAttempts attempts."
}

$ghExe = Resolve-Tool "gh" @(
    "$env:ProgramFiles\GitHub CLI\gh.exe",
    "${env:ProgramFiles(x86)}\GitHub CLI\gh.exe",
    "$env:LOCALAPPDATA\Programs\GitHub CLI\gh.exe"
) "Install with: winget install --id GitHub.cli"

$adbExe = Resolve-Tool "adb" @(
    "$env:LOCALAPPDATA\Android\Sdk\platform-tools\adb.exe",
    "C:\platform-tools\adb.exe"
) "Ensure Android platform-tools (adb) is installed and in PATH."

# 1. Verify ADB device connection
Write-Host "[1/5] Checking ADB device..." -ForegroundColor Cyan
$adbState = (& $adbExe get-state 2>&1)
if ($LASTEXITCODE -ne 0 -or ($adbState | Out-String).Trim() -ne "device") {
    throw "No ADB device in 'device' state. Output: $adbState"
}

# 2. Resolve GitHub repo (without requiring git.exe in PATH) and CI run ID
if ([string]::IsNullOrWhiteSpace($Repo)) {
    $gitConfig = Join-Path $PSScriptRoot "..\.git\config"
    if (Test-Path $gitConfig) {
        $cfgText = Get-Content $gitConfig -Raw
        if ($cfgText -match '(?m)github\.com[:/]([^/\s]+/[^/\s]+?)(?:\.git)?\s*$') {
            $Repo = $Matches[1].Trim()
        }
    }
}
$repoArgs = @()
if (-not [string]::IsNullOrWhiteSpace($Repo)) {
    $repoArgs = @("-R", $Repo)
}

if ([string]::IsNullOrWhiteSpace($RunId)) {
    $branchArgs = @()
    if ([string]::IsNullOrWhiteSpace($Branch)) {
        Write-Host "[2/5] Querying latest successful CI run across all branches..." -ForegroundColor Cyan
    } else {
        Write-Host "[2/5] Querying latest successful CI run on branch '$Branch'..." -ForegroundColor Cyan
        $branchArgs = @("--branch", $Branch)
    }
    $runJson = Invoke-WithRetry {
        & $ghExe run list @repoArgs @branchArgs --workflow ci.yml --status success --limit 1 --json databaseId,headSha,headBranch
    }
    $runs = ($runJson | Out-String) | ConvertFrom-Json
    if (-not $runs -or $runs.Count -eq 0) {
        throw "No successful CI runs found in workflow 'ci.yml'."
    }
    $run = $runs[0]
    $RunId = "$($run.databaseId)"
    Write-Host "      Found run $RunId ($($run.headSha.Substring(0, 7))) on branch '$($run.headBranch)'" -ForegroundColor Gray
} else {
    Write-Host "[2/5] Using specified CI run ID: $RunId" -ForegroundColor Cyan
}

# 3. Download and extract artifact
$workDir = Join-Path $env:TEMP "fluxui-adb-update-$RunId"
if (Test-Path $workDir) {
    Remove-Item -Path $workDir -Recurse -Force
}
New-Item -ItemType Directory -Path $workDir | Out-Null

try {
    Write-Host "[3/5] Downloading artifact '$ArtifactName' from run $RunId..." -ForegroundColor Cyan
    Invoke-WithRetry {
        & $ghExe run download $RunId @repoArgs --name $ArtifactName --dir $workDir
    } | Out-Null

    $zipPath = Join-Path $workDir "$ArtifactName.zip"
    if (Test-Path $zipPath) {
        $extractDir = Join-Path $workDir "extracted"
        Expand-Archive -Path $zipPath -DestinationPath $extractDir -Force
        $packageDir = Join-Path $extractDir "fluxui"
    } elseif (Test-Path (Join-Path $workDir "fluxui")) {
        $packageDir = Join-Path $workDir "fluxui"
    } elseif (Test-Path (Join-Path $workDir "bin\fluxui")) {
        $packageDir = $workDir
    } else {
        throw "Unexpected artifact layout in '$workDir'."
    }

    $localBin = Join-Path $packageDir "bin\fluxui"
    $localLaunch = Join-Path $packageDir "launch.sh"
    if (-not (Test-Path $localBin) -or -not (Test-Path $localLaunch)) {
        throw "Artifact is missing required files (bin/fluxui or launch.sh) under '$packageDir'."
    }

    # 4. Push to device
    Write-Host "[4/5] Pushing package to '$TargetDir'..." -ForegroundColor Cyan
    & $adbExe shell "mkdir -p '$TargetDir'"
    if ($LASTEXITCODE -ne 0) { throw "Failed to create target directory '$TargetDir' on device." }

    & $adbExe push "$packageDir\." "$TargetDir/"
    if ($LASTEXITCODE -ne 0) { throw "adb push failed." }

    & $adbExe shell "chmod 0755 '$TargetDir/bin/fluxui' '$TargetDir/launch.sh'; if [ -f '$TargetDir/lib/librkcrypto.so' ]; then chmod 0755 '$TargetDir/lib/librkcrypto.so'; fi"
    if ($LASTEXITCODE -ne 0) { throw "Failed to chmod executables on device." }

    # 5. Verify checksum and sync
    Write-Host "[5/5] Verifying checksum and running sync..." -ForegroundColor Cyan
    $localHash = (Get-FileHash -Path $localBin -Algorithm SHA256).Hash.ToLowerInvariant()
    $remoteHashOut = (& $adbExe shell "sha256sum '$TargetDir/bin/fluxui'" 2>&1) | Out-String
    if ($LASTEXITCODE -ne 0) {
        throw "Failed to compute remote sha256sum: $remoteHashOut"
    }
    $remoteHash = ($remoteHashOut.Trim() -split '\s+')[0].ToLowerInvariant()

    if ($localHash -ne $remoteHash) {
        throw "SHA256 mismatch! Local=$localHash Remote=$remoteHash"
    }

    & $adbExe shell 'sync'
    if ($LASTEXITCODE -ne 0) { throw "Device sync failed." }

    if (-not $NoReboot) {
        Write-Host "      Rebooting device..." -ForegroundColor Gray
        & $adbExe reboot
        if ($LASTEXITCODE -ne 0) { throw "Device reboot failed." }
    }

    Write-Host "Update complete! Verified SHA256: $localHash" -ForegroundColor Green
} finally {
    if (Test-Path $workDir) {
        Remove-Item -Path $workDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
