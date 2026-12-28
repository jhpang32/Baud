#!/usr/bin/env pwsh
<#
.SYNOPSIS
    Packages a compiled Windows `baud.exe` binary into an Inno Setup 6 installer (.exe).

.EXAMPLE
    .\scripts\package_windows_installer.ps1 `
      -Binary target\x86_64-pc-windows-msvc\release\baud.exe `
      -Arch x86_64 `
      -Version 0.2.0 `
      -OutputDir dist
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$Binary,

    [ValidateSet('x86_64', 'x64', 'arm64', 'aarch64')]
    [string]$Arch = 'x86_64',

    [string]$Version = '',

    [string]$OutputDir = 'dist',

    [string]$OutputBaseName = ''
)

$ErrorActionPreference = 'Stop'

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RepoRoot = (Resolve-Path (Join-Path $ScriptDir '..')).Path

if (-not (Test-Path -LiteralPath $Binary -PathType Leaf)) {
    throw "Windows binary not found at '$Binary'"
}
$BinaryAbs = (Resolve-Path -LiteralPath $Binary).Path

if ([string]::IsNullOrWhiteSpace($Version)) {
    $cargoToml = Get-Content -LiteralPath (Join-Path $RepoRoot 'Cargo.toml') -Raw
    if ($cargoToml -match '(?m)^version\s*=\s*"([^"]+)"') {
        $Version = $Matches[1]
    } else {
        $Version = '0.2.0'
    }
}
$Version = $Version.TrimStart('v')

# Build a strictly numeric 4-part PE VersionInfoVersion (e.g. `0.2.0-abc1234` -> `0.2.0.0`).
$baseSemver = ($Version -split '[-+]')[0]
$parts = @($baseSemver -split '\.' | Where-Object { $_ -match '^\d+$' })
while ($parts.Count -lt 4) { $parts += '0' }
$NumericVersion = ($parts[0..3] -join '.')

switch ($Arch.ToLowerInvariant()) {
    'x86_64'  { $IssArch = 'x64';   $PlatformTag = 'windows-x86_64' }
    'x64'     { $IssArch = 'x64';   $PlatformTag = 'windows-x86_64' }
    'arm64'   { $IssArch = 'arm64'; $PlatformTag = 'windows-arm64' }
    'aarch64' { $IssArch = 'arm64'; $PlatformTag = 'windows-arm64' }
}

if ([string]::IsNullOrWhiteSpace($OutputBaseName)) {
    $OutputBaseName = "Baud-$Version-$PlatformTag-setup"
}

if (-not (Test-Path -LiteralPath $OutputDir)) {
    New-Item -ItemType Directory -Force -Path $OutputDir | Out-Null
}
$OutputDirAbs = (Resolve-Path -LiteralPath $OutputDir).Path

function Find-Iscc {
    $cmd = Get-Command 'ISCC.exe' -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }

    $candidates = [System.Collections.Generic.List[string]]::new()
    $candidates.Add('C:\Program Files (x86)\Inno Setup 6\ISCC.exe')
    $candidates.Add('C:\Program Files\Inno Setup 6\ISCC.exe')
    if (-not [string]::IsNullOrWhiteSpace($env:LOCALAPPDATA)) {
        $candidates.Add((Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe'))
    }
    foreach ($regPath in @(
        'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\Inno Setup 6_is1',
        'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Inno Setup 6_is1',
        'HKCU:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Inno Setup 6_is1'
    )) {
        $loc = (Get-ItemProperty -Path $regPath -Name 'InstallLocation' -ErrorAction SilentlyContinue).InstallLocation
        if (-not [string]::IsNullOrWhiteSpace($loc)) {
            $candidates.Add((Join-Path $loc 'ISCC.exe'))
        }
    }
    foreach ($candidate in $candidates) {
        if ($candidate -and (Test-Path -LiteralPath $candidate -PathType Leaf)) {
            return $candidate
        }
    }
    return $null
}

$iscc = Find-Iscc
if (-not $iscc) {
    throw "Inno Setup 6 compiler (ISCC.exe) not found. Install via 'winget install JRSoftware.InnoSetup' or 'choco install innosetup'."
}

$issPath = Join-Path $ScriptDir 'baud.iss'
Write-Host "==> Building Windows installer ($OutputBaseName.exe) with $iscc..." -ForegroundColor Cyan

& $iscc `
    "/DAppVersion=$Version" `
    "/DNumericVersion=$NumericVersion" `
    "/DAppArch=$IssArch" `
    "/DBinaryPath=$BinaryAbs" `
    "/DRepoRoot=$RepoRoot" `
    "/DOutputDir=$OutputDirAbs" `
    "/DOutputBaseFilename=$OutputBaseName" `
    $issPath

if ($LASTEXITCODE -ne 0) {
    throw "ISCC.exe failed with exit code $LASTEXITCODE"
}

$expectedExe = Join-Path $OutputDirAbs "$OutputBaseName.exe"
if (-not (Test-Path -LiteralPath $expectedExe -PathType Leaf)) {
    throw "Expected installer was not produced at '$expectedExe'"
}

$sizeMb = [math]::Round((Get-Item -LiteralPath $expectedExe).Length / 1MB, 2)
Write-Host "OK: Built $expectedExe ($sizeMb MiB)" -ForegroundColor Green
