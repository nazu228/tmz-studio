param()
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$failed = $false

function Invoke-Step([string]$Name, [scriptblock]$Command) {
    Write-Host "==> $Name"
    $ErrorActionPreference = "Continue"
    & $Command
    if ($LASTEXITCODE -ne 0) { throw "FAILED: $Name (exit $LASTEXITCODE)" }
}

Push-Location $root
try {
    Invoke-Step "apps/ui typecheck" { npm --prefix apps/ui run typecheck }
    Invoke-Step "apps/ui build" { npm --prefix apps/ui run build }
    Invoke-Step "apps/ui vitest" { npm --prefix apps/ui run test }
    Invoke-Step "cargo test --workspace" { cargo test --workspace }
}
catch {
    $failed = $true
    Write-Host $_.Exception.Message
}
finally {
    Pop-Location
}
if ($failed) { exit 1 }
Write-Host "All checks passed."
