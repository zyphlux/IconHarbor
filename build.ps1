$ErrorActionPreference = 'Stop'
Push-Location $PSScriptRoot
try {
    $compiler = Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
    & $compiler /nologo /nowarn:0649 /target:winexe /win32icon:assets\IconHarbor.ico /resource:assets\IconHarbor.ico,IconHarbor.ico /r:System.Web.Extensions.dll /out:IconHarbor.exe IconHarbor.cs
    if ($LASTEXITCODE -ne 0) { throw 'Compilation failed' }
    $check = Start-Process "$PSScriptRoot\IconHarbor.exe" -ArgumentList selftest -WindowStyle Hidden -PassThru -Wait
    if ($check.ExitCode -ne 0) { throw 'See IconHarbor.log for test failures' }
    Write-Output 'Built IconHarbor.exe and passed self-tests.'
} finally {
    Pop-Location
}
