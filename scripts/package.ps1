#!/usr/bin/env pwsh
# SPDX-License-Identifier: GPL-3.0-only
# Build the portable Windows x64 zip and its SHA-256 checksum:
#   dist/QuackTail-<version>-win-x64.zip   (QuackTail.exe, LICENSE, README.md, THIRD-PARTY-LICENSES.html)
#   dist/SHA256SUMS.txt                    (<sha256>  QuackTail-<version>-win-x64.zip)
# The optional -Tag must be exactly v<Cargo.toml version> or packaging fails.
param(
    [string]$Tag,
    [string]$Exe
)

$ErrorActionPreference = 'Stop'

$repoRoot = Split-Path -Parent $PSScriptRoot
$cargoToml = Join-Path $repoRoot 'Cargo.toml'
$cargoText = Get-Content -LiteralPath $cargoToml -Raw -Encoding UTF8
if ($cargoText -notmatch '(?m)^version\s*=\s*"([^"]+)"\s*$') {
    throw "Could not read package version from $cargoToml"
}
$version = $Matches[1].Trim()
if ($version -notmatch '^\d+\.\d+\.\d+([-.+][0-9A-Za-z.-]+)?$') {
    throw "Unexpected package version in ${cargoToml}: $version"
}
if ($Tag -and $Tag -ne "v$version") {
    throw "Tag '$Tag' does not match Cargo.toml version '$version' (expected 'v$version')"
}

if (-not $Exe) {
    $target = 'x86_64-pc-windows-msvc'
    & cargo build --release --locked --target $target
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build failed with exit code $LASTEXITCODE"
    }
    $Exe = Join-Path $repoRoot "target/$target/release/QuackTail.exe"
}
if (-not (Test-Path -LiteralPath $Exe -PathType Leaf)) {
    throw "QuackTail executable not found: $Exe"
}
$Exe = (Resolve-Path -LiteralPath $Exe).Path

$distDir = Join-Path $repoRoot 'dist'
$zipName = "QuackTail-$version-win-x64.zip"
$zipPath = Join-Path $distDir $zipName
$stageDir = Join-Path $distDir "QuackTail-$version-win-x64"
$sumsPath = Join-Path $distDir 'SHA256SUMS.txt'

New-Item -ItemType Directory -Path $distDir -Force | Out-Null
if (Test-Path -LiteralPath $stageDir) {
    Remove-Item -LiteralPath $stageDir -Recurse -Force
}
New-Item -ItemType Directory -Path $stageDir -Force | Out-Null

Copy-Item -LiteralPath $Exe -Destination (Join-Path $stageDir 'QuackTail.exe') -Force
$documents = @('LICENSE', 'README.md', 'THIRD-PARTY-LICENSES.html')
foreach ($name in $documents) {
    $source = Join-Path $repoRoot $name
    if (-not (Test-Path -LiteralPath $source -PathType Leaf)) {
        throw "Required release file missing: $source"
    }
    Copy-Item -LiteralPath $source -Destination (Join-Path $stageDir $name) -Force
}

if (Test-Path -LiteralPath $zipPath) {
    Remove-Item -LiteralPath $zipPath -Force
}
Compress-Archive -Path (Join-Path $stageDir '*') -DestinationPath $zipPath

# The archive must hold exactly the four release files at its root.
Add-Type -AssemblyName System.IO.Compression.FileSystem
$expected = @('QuackTail.exe', 'LICENSE', 'README.md', 'THIRD-PARTY-LICENSES.html')
$archive = [System.IO.Compression.ZipFile]::OpenRead($zipPath)
try {
    $entries = @($archive.Entries | ForEach-Object { $_.FullName })
} finally {
    $archive.Dispose()
}
$missing = @($expected | Where-Object { $entries -notcontains $_ })
$extra = @($entries | Where-Object { $expected -notcontains $_ })
if ($missing.Count -gt 0 -or $extra.Count -gt 0) {
    throw "Unexpected zip contents: entries=[$($entries -join ', ')] missing=[$($missing -join ', ')] extra=[$($extra -join ', ')]"
}

$sha256 = (Get-FileHash -LiteralPath $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
$sumsLine = "$sha256  $zipName`n"
[System.IO.File]::WriteAllText($sumsPath, $sumsLine, [System.Text.UTF8Encoding]::new($false))

Write-Host "Packaged $zipPath"
Write-Host "Checksum $sumsPath ($sha256)"

if ($env:GITHUB_OUTPUT) {
    Add-Content -LiteralPath $env:GITHUB_OUTPUT -Value "version=$version"
    Add-Content -LiteralPath $env:GITHUB_OUTPUT -Value "zip_name=$zipName"
    Add-Content -LiteralPath $env:GITHUB_OUTPUT -Value "sha256=$sha256"
}
