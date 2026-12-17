# Purpose: build the main program; Debug by default, Release when --release is passed

# Parameters
param(
    [switch]$Release
)

# Support the --release style (PowerShell 7+ parses --release into $args rather than a switch)
if ($args -contains '--release' -or $args -contains 'release') { $Release = $true }

# Error handling
$ErrorActionPreference = "Stop"
trap {
    Write-Host "Command aborted: $($_.Exception.Message)" -ForegroundColor Red
    Write-Host "$($_.InvocationInfo.ScriptName):$($_.InvocationInfo.ScriptLineNumber)" -ForegroundColor Red
    exit 1
}

# Paths and configuration
$config = if ($Release) { "Release" } else { "Debug" }
$repoRoot = Split-Path -Parent $PSScriptRoot
$mainOutDir = Join-Path $repoRoot ".run"
# Pin the target runtime to Windows x64
$runtimeIdentifier = "win-x64"
# Shared Windows resource directories inside packages
$runtimeKeepNames = @("win", "win-x64")

# Remove non-Windows-x64 runtime directories
function Remove-NonWinX64Runtimes {
    param(
        [Parameter(Mandatory = $true)]
        [string]$TargetDir
    )

    $runtimesDir = Join-Path $TargetDir "runtimes"
    if (-not (Test-Path -LiteralPath $runtimesDir)) { return }
    Get-ChildItem -LiteralPath $runtimesDir -Directory -ErrorAction SilentlyContinue | ForEach-Object {
        if (-not ($runtimeKeepNames -contains $_.Name)) {
            Remove-Item -LiteralPath $_.FullName -Recurse -Force -ErrorAction Stop
        }
    }
}

# Final cleanup of the output directory
function Normalize-RuntimesForWinX64 {
    Remove-NonWinX64Runtimes -TargetDir $mainOutDir
}

# Make sure the output directory exists
if (-not (Test-Path -LiteralPath $mainOutDir)) {
    New-Item -ItemType Directory -Path $mainOutDir -Force | Out-Null
}
$buildProjects = @(
    @{ Name = "main program"; Path = (Join-Path $repoRoot "src\QuackTail.csproj"); OutDir = $mainOutDir; ExtraArgs = @("/property:OutDir=$mainOutDir\", "/property:RuntimeIdentifier=$runtimeIdentifier", "/property:PlatformTarget=x64") }
)

Write-Host "Build configuration: $config" -ForegroundColor Cyan

# Build the main program
foreach ($item in $buildProjects) {
    if (-not (Test-Path -LiteralPath $item.Path)) {
        throw "Build failed: project file not found ($($item.Name))`nPath: $($item.Path)"
    }

    Write-Host "Building: $($item.Name)" -ForegroundColor Cyan
    # Output goes into the .run directory structure
    dotnet build $item.Path --configuration $config --nologo --verbosity quiet /property:GenerateFullPaths=true @($item.ExtraArgs)
    if ($LASTEXITCODE -ne 0) {
        throw "Build failed: $($item.Name) (exit code $LASTEXITCODE)`nProject: $($item.Path)"
    }
}

# Remove runtime assets for unrelated platforms (final state)
Normalize-RuntimesForWinX64

Write-Host "Build complete." -ForegroundColor Green
