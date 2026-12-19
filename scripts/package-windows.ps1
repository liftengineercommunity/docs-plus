# Build and package the Windows x64 executables. Does not contact GitHub.
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
if ($env:PROCESSOR_ARCHITECTURE -ne 'AMD64') {
    throw 'Run this script on Windows x64 with an x64 PowerShell.'
}

Push-Location (Join-Path $PSScriptRoot '..')
try {
    $platform = 'windows-x64'
    $outDir = Join-Path (Get-Location).Path "target\dist\$platform"
    $cliArchive = "docs-plus-$platform.zip"
    $appArchive = "docs-plus-app-$platform.zip"

    cargo build --locked --release -p docs-plus
    if ($LASTEXITCODE -ne 0) { throw 'CLI build failed.' }

    pnpm --dir apps/desktop install --frozen-lockfile
    if ($LASTEXITCODE -ne 0) { throw 'Frontend dependency installation failed.' }

    Push-Location 'apps/desktop'
    try {
        & .\node_modules\.bin\tauri.cmd build --no-bundle -- --locked
        if ($LASTEXITCODE -ne 0) { throw 'Desktop build failed.' }
    } finally {
        Pop-Location
    }

    $null = New-Item -ItemType Directory -Path $outDir -Force
    Compress-Archive -LiteralPath @('target/release/docs-plus.exe', 'LICENSE') -DestinationPath (Join-Path $outDir $cliArchive) -Force
    Compress-Archive -LiteralPath @('target/release/docs-plus-desktop.exe', 'LICENSE') -DestinationPath (Join-Path $outDir $appArchive) -Force

    $checksums = foreach ($archive in @($appArchive, $cliArchive)) {
        $hash = (Get-FileHash -LiteralPath (Join-Path $outDir $archive) -Algorithm SHA256).Hash.ToLowerInvariant()
        "$hash  $archive"
    }
    $checksumPath = Join-Path $outDir "SHA256SUMS-$platform"
    [System.IO.File]::WriteAllLines($checksumPath, [string[]]$checksums, [System.Text.UTF8Encoding]::new($false))
    Get-ChildItem -LiteralPath $outDir -File
} finally {
    Pop-Location
}
