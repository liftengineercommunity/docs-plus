# Install docs+ from the latest GitHub Release (Windows x64).
# DOCS_PLUS_BASE_URL and -InstallDir can be used to test a different distribution.
[CmdletBinding()]
param(
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'Programs\docs-plus'),
    [switch]$SkipPathUpdate
)

$ErrorActionPreference = 'Stop'
$platform = 'windows-x64'
$cliArchive = "docs-plus-$platform.zip"
$appArchive = "docs-plus-app-$platform.zip"
$checksumFile = "SHA256SUMS-$platform"
$baseUrl = $env:DOCS_PLUS_BASE_URL
if (-not $baseUrl) {
    $baseUrl = 'https://github.com/liftengineercommunity/docs-plus/releases/latest/download'
}

$architecture = $env:PROCESSOR_ARCHITECTURE
if ($env:PROCESSOR_ARCHITEW6432) {
    $architecture = $env:PROCESSOR_ARCHITEW6432
}
if ($architecture -ne 'AMD64') {
    throw 'This installer requires Windows x64.'
}

# Use a staging directory next to the final installation so it can be moved
# into place after all downloads and checks have succeeded.
$InstallDir = [System.IO.Path]::GetFullPath($InstallDir)
$parent = Split-Path -Parent $InstallDir
if (-not $parent -or $InstallDir -eq $parent) {
    throw 'Choose an installation directory, not a drive root.'
}
$null = New-Item -ItemType Directory -Path $parent -Force
if (Test-Path -LiteralPath $InstallDir) {
    if (-not (Test-Path -LiteralPath (Join-Path $InstallDir '.docs-plus-installed') -PathType Leaf)) {
        throw "Another folder already exists at $InstallDir. Choose a different installation directory."
    }
}

$stage = Join-Path $parent ('.docs-plus-stage-' + [guid]::NewGuid().ToString('N'))
$backup = Join-Path $stage 'previous'
$payload = Join-Path $stage 'payload'
$null = New-Item -ItemType Directory -Path $stage
$null = New-Item -ItemType Directory -Path $payload
$installed = $false

try {
    Write-Host 'Downloading docs+...'
    foreach ($file in @($checksumFile, $cliArchive, $appArchive)) {
        $destination = Join-Path $stage $file
        curl.exe --fail --silent --show-error --location --retry 2 --output $destination "$baseUrl/$file"
        if ($LASTEXITCODE -ne 0) {
            throw "Could not download $file. Check whether the Windows release is available."
        }
    }

    $expectedHashes = @{}
    foreach ($line in Get-Content -LiteralPath (Join-Path $stage $checksumFile)) {
        if ($line -match '^([0-9a-fA-F]{64})  (.+)$') {
            $expectedHashes[$Matches[2]] = $Matches[1]
        }
    }
    foreach ($archive in @($cliArchive, $appArchive)) {
        $archivePath = Join-Path $stage $archive
        $actualHash = (Get-FileHash -LiteralPath $archivePath -Algorithm SHA256).Hash
        if (-not $expectedHashes.ContainsKey($archive) -or $actualHash -ne $expectedHashes[$archive]) {
            throw "SHA-256 verification failed for $archive."
        }
        $archiveDir = Join-Path $stage ([System.IO.Path]::GetFileNameWithoutExtension($archive))
        Expand-Archive -LiteralPath $archivePath -DestinationPath $archiveDir
    }

    $cliDir = Join-Path $stage ([System.IO.Path]::GetFileNameWithoutExtension($cliArchive))
    $appDir = Join-Path $stage ([System.IO.Path]::GetFileNameWithoutExtension($appArchive))
    Copy-Item -LiteralPath (Join-Path $cliDir 'docs-plus.exe') -Destination $payload
    Copy-Item -LiteralPath (Join-Path $appDir 'docs-plus-desktop.exe') -Destination $payload
    Copy-Item -LiteralPath (Join-Path $cliDir 'LICENSE') -Destination $payload
    $launcher = @"
@echo off
setlocal
if "%~1"=="" (
    start "" "%~dp0docs-plus-desktop.exe" --repo "%CD%"
) else (
    start "" "%~dp0docs-plus-desktop.exe" --repo "%~1"
)
"@
    [System.IO.File]::WriteAllText((Join-Path $payload 'docs-plus-app.cmd'), $launcher, [System.Text.Encoding]::ASCII)
    $null = New-Item -ItemType File -Path (Join-Path $payload '.docs-plus-installed')

    if (Test-Path -LiteralPath $InstallDir) {
        [System.IO.Directory]::Move($InstallDir, $backup)
    }
    try {
        [System.IO.Directory]::Move($payload, $InstallDir)
        $installed = $true
    } catch {
        if (Test-Path -LiteralPath $backup) {
            [System.IO.Directory]::Move($backup, $InstallDir)
        }
        throw
    }

    if (-not $SkipPathUpdate) {
        $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
        $alreadyOnPath = @($userPath -split ';' | Where-Object {
            [Environment]::ExpandEnvironmentVariables($_.Trim('"')).TrimEnd('\') -ieq $InstallDir.TrimEnd('\')
        }).Count -gt 0
        try {
            if (-not $alreadyOnPath) {
                $newPath = if ($userPath) { "$InstallDir;$userPath" } else { $InstallDir }
                [Environment]::SetEnvironmentVariable('Path', $newPath, 'User')
            }
            Write-Host 'Open a new PowerShell window to use docs-plus and docs-plus-app.'
        } catch {
            Write-Warning "Could not update PATH. Run the commands directly from $InstallDir."
        }
    }
    Write-Host "docs+ is installed in $InstallDir"
    Write-Host 'Run docs-plus-app from your Git repository to open the desktop app.'
} finally {
    # Preserve the previous installation if a failed rollback still needs it.
    if ((Test-Path -LiteralPath $backup) -and -not $installed) {
        Write-Warning "Previous installation preserved at $backup"
    } else {
        Remove-Item -LiteralPath $stage -Recurse -Force
    }
}
