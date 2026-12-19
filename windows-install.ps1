# Install docs+ from the latest GitHub Release (Windows x64).
# DOCS_PLUS_BASE_URL and -InstallDir can be used to test a different distribution.
[CmdletBinding()]
param(
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'Programs\docs-plus'),
    [switch]$SkipPathUpdate
)

$ErrorActionPreference = 'Stop'

# WebView2 is registered in the 32-bit machine registry or the user registry.
# https://learn.microsoft.com/microsoft-edge/webview2/concepts/distribution
function Test-WebView2Runtime {
    param([Microsoft.Win32.RegistryKey[]]$RegistryRoots)

    $clientKey = 'SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}'
    foreach ($root in $RegistryRoots) {
        $key = $root.OpenSubKey($clientKey)
        if ($null -eq $key) {
            continue
        }
        try {
            $version = [version]'0.0.0.0'
            $value = $key.GetValue('pv')
            if ([version]::TryParse([string]$value, [ref]$version) -and $version -gt [version]'0.0.0.0') {
                return $true
            }
        } finally {
            $key.Dispose()
        }
    }
    return $false
}

# Preserve the unexpanded registry value and its existing registry type.
# An existing entry is expanded only when comparing it to the install directory.
function Add-DirectoryToPath {
    param(
        [Microsoft.Win32.RegistryKey]$RegistryKey,
        [string]$Directory
    )

    $userPath = $RegistryKey.GetValue(
        'Path',
        $null,
        [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames
    )
    $valueKind = if ($null -eq $userPath) {
        [Microsoft.Win32.RegistryValueKind]::ExpandString
    } else {
        $RegistryKey.GetValueKind('Path')
    }
    if ($valueKind -notin @(
        [Microsoft.Win32.RegistryValueKind]::String,
        [Microsoft.Win32.RegistryValueKind]::ExpandString
    )) {
        throw "Unsupported registry type for PATH: $valueKind"
    }

    foreach ($entry in ($userPath -split ';')) {
        $candidate = $entry.Trim().Trim('"')
        if ($valueKind -eq [Microsoft.Win32.RegistryValueKind]::ExpandString) {
            $candidate = [Environment]::ExpandEnvironmentVariables($candidate)
        }
        if ($candidate.TrimEnd('\') -ieq $Directory.TrimEnd('\')) {
            return $false
        }
    }

    $newPath = if ($userPath) { "$Directory;$userPath" } else { $Directory }
    $RegistryKey.SetValue('Path', $newPath, $valueKind)
    return $true
}

# A direct registry write does not notify Explorer and other running processes.
# https://learn.microsoft.com/windows/win32/winmsg/wm-settingchange
function Send-EnvironmentChangeNotification {
    if (-not ('DocsPlus.NativeEnvironment' -as [type])) {
        Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;

namespace DocsPlus {
    public static class NativeEnvironment {
        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        public static extern IntPtr SendMessageTimeout(
            IntPtr window, uint message, UIntPtr wParam, string lParam,
            uint flags, uint timeout, out UIntPtr result);
    }
}
"@
    }
    $broadcastWindow = [IntPtr]0xffff
    $settingChangeMessage = 0x001A
    $abortIfHung = 2
    $result = [UIntPtr]::Zero
    $status = [DocsPlus.NativeEnvironment]::SendMessageTimeout(
        $broadcastWindow, $settingChangeMessage, [UIntPtr]::Zero, 'Environment', $abortIfHung, 1000, [ref]$result
    )
    if ($status -eq [IntPtr]::Zero) {
        throw 'Windows did not acknowledge the environment change.'
    }
}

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

$machineRegistry = [Microsoft.Win32.RegistryKey]::OpenBaseKey(
    [Microsoft.Win32.RegistryHive]::LocalMachine,
    [Microsoft.Win32.RegistryView]::Registry32
)
try {
    $hasWebView2 = Test-WebView2Runtime -RegistryRoots @($machineRegistry, [Microsoft.Win32.Registry]::CurrentUser)
} finally {
    $machineRegistry.Dispose()
}
if (-not $hasWebView2) {
    throw 'Microsoft Edge WebView2 Runtime is required. Install it from https://developer.microsoft.com/microsoft-edge/webview2/#download-section and run this installer again.'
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
setlocal DisableDelayedExpansion
set "repo=%CD%"
if not "%~1"=="" set "repo=%~f1"
rem A final backslash before a quote is interpreted as an escaped quote.
if "%repo:~-1%"=="\" set "repo=%repo%."
start "" "%~dp0docs-plus-desktop.exe" --repo "%repo%"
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
        try {
            $environmentKey = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
            try {
                $changed = Add-DirectoryToPath -RegistryKey $environmentKey -Directory $InstallDir
            } finally {
                $environmentKey.Dispose()
            }
            if ($changed) {
                try {
                    Send-EnvironmentChangeNotification
                } catch {
                    Write-Warning 'PATH was updated. Sign out and sign in again if the new commands are unavailable.'
                }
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
