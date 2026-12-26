$ErrorActionPreference = 'Stop'
Push-Location $PSScriptRoot
try {
    cargo test --quiet
    if ($LASTEXITCODE -ne 0) { throw 'Tests failed' }
    cargo build --release --quiet
    if ($LASTEXITCODE -ne 0) { throw 'Build failed' }
    Copy-Item target\release\IconHarbor.exe IconHarbor.exe -Force
    $size = [math]::Round((Get-Item IconHarbor.exe).Length / 1KB)
    Write-Output "Built IconHarbor.exe ($size KB) and passed tests."
} finally {
    Pop-Location
}
