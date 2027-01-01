<#
.SYNOPSIS
Builds the release sb.exe and saves it as a versioned installer artifact.

.DESCRIPTION
Builds cli with cargo build --release --locked, reads the SB_BUILD_V1 marker from
the built executable and copies it to installer\dist as
sb-<version>+build.<yyyyMMdd-HHmm>-<source>-windows-<arch>.exe (UTC build time).
Older sb-*.exe artifacts in installer\dist are deleted. With -Install, the
installed bin\sb.exe then runs start, which installs the new build through the
trusted updater. -WhatIf shows the steps without building, copying or deleting.

.PARAMETER Install
After packaging, run the installed bin\sb.exe start to install the new build.

.EXAMPLE
.\installer\build-installer.ps1
Builds and packages the artifact, removing older ones from installer\dist.

.EXAMPLE
.\installer\build-installer.ps1 -Install
Also installs the new build through the installed bin\sb.exe.
#>
[CmdletBinding(SupportsShouldProcess)]
param(
    [switch]$Install
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $PSScriptRoot
$cli = Join-Path $root 'cli'
$dist = Join-Path $PSScriptRoot 'dist'
$exe = Join-Path $cli 'target\release\sb.exe'

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw 'cargo was not found on PATH. Install the Rust toolchain first.'
}

if ($PSCmdlet.ShouldProcess($cli, 'cargo build --release --locked')) {
    Push-Location $cli
    try {
        & cargo build --release --locked
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build failed with exit code $LASTEXITCODE."
        }
    }
    finally {
        Pop-Location
    }
}

if (-not (Test-Path -LiteralPath $exe)) {
    Write-Host "No built executable at $exe; nothing to package."
    return
}

$bytes = [System.IO.File]::ReadAllBytes($exe)
$text = [System.Text.Encoding]::ASCII.GetString($bytes)
$pattern = 'SB_BUILD_V1\|(\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?)\|(\d{1,39})\|([a-f0-9]{16})\|END_SB_BUILD(?:\|(release|debug)\|)?'
$distinct = @([regex]::Matches($text, $pattern) | ForEach-Object { $_.Value } | Sort-Object -Unique)
if ($distinct.Count -eq 0) {
    throw "No SB_BUILD_V1 marker found in $exe."
}
if ($distinct.Count -gt 1) {
    throw "The executable $exe holds different build markers; refusing to name the artifact."
}
$marker = [regex]::Match($text, $pattern)
$version = $marker.Groups[1].Value
$source = $marker.Groups[3].Value

$stamp = [System.Numerics.BigInteger]::Parse($marker.Groups[2].Value)
$seconds = [System.Numerics.BigInteger]::Divide($stamp, [System.Numerics.BigInteger]::new(1000000000))
try {
    $built = [DateTimeOffset]::FromUnixTimeSeconds([long]$seconds).UtcDateTime
}
catch {
    throw "The build stamp in $exe is out of range for a date."
}

$arch = switch ($env:PROCESSOR_ARCHITECTURE) {
    'AMD64' { 'x64' }
    'ARM64' { 'arm64' }
    default { throw "Unsupported architecture: $env:PROCESSOR_ARCHITECTURE." }
}
$name = "sb-$version+build.$($built.ToString('yyyyMMdd-HHmm'))-$source-windows-$arch.exe"
$target = Join-Path $dist $name

if ($PSCmdlet.ShouldProcess($target, 'Save versioned installer artifact')) {
    New-Item -ItemType Directory -Path $dist -Force | Out-Null
    Copy-Item -LiteralPath $exe -Destination $target -Force
    $size = (Get-Item -LiteralPath $target).Length
    Write-Host "Saved $target ($size bytes)."
}

$old = @()
if (Test-Path -LiteralPath $dist) {
    $old = @(Get-ChildItem -LiteralPath $dist -Filter 'sb-*.exe' -File |
        Where-Object { $_.Name -ne $name })
}
foreach ($file in $old) {
    if ($PSCmdlet.ShouldProcess($file.FullName, 'Delete old installer artifact')) {
        Remove-Item -LiteralPath $file.FullName -Force
        Write-Host "Deleted $($file.FullName)."
    }
}

if ($Install) {
    $installed = Join-Path $root 'bin\sb.exe'
    if (-not (Test-Path -LiteralPath $installed)) {
        throw "No installed executable at $installed; run sb start once by hand first."
    }
    if ($PSCmdlet.ShouldProcess($installed, 'Run start to install the new build')) {
        Push-Location $root
        try {
            & $installed start
            if ($LASTEXITCODE -ne 0) {
                throw "sb start failed with exit code $LASTEXITCODE."
            }
        }
        finally {
            Pop-Location
        }
    }
}
