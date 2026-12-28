#!/usr/bin/env pwsh
# Local verification script (mirrors .github/workflows/ci.yml)
$ErrorActionPreference = 'Stop'

$RepoRoot = Resolve-Path (Join-Path $PSScriptRoot '..')
Push-Location $RepoRoot
try {
    function Invoke-Step([string]$Name, [scriptblock]$Action) {
        Write-Host "`n==> $Name" -ForegroundColor Cyan
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        & $Action
        if ($LASTEXITCODE -ne 0) {
            Write-Host "FAILED: $Name (exit $LASTEXITCODE)" -ForegroundColor Red
            exit $LASTEXITCODE
        }
        Write-Host "OK: $Name ($([math]::Round($sw.Elapsed.TotalSeconds, 2))s)" -ForegroundColor Green
    }

    Invoke-Step "cargo check --locked --all-targets" {
        cargo check --locked --all-targets
    }

    Invoke-Step "cargo clippy --locked --all-targets -- -D warnings" {
        cargo clippy --locked --all-targets -- -D warnings
    }

    Invoke-Step "cargo test --locked (unit + mock serial E2E + headless GPUI UI)" {
        cargo test --locked
    }

    Write-Host "`nAll verification checks passed!" -ForegroundColor Green
} finally {
    Pop-Location
}
