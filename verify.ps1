# Checks disktree's totals against what Windows reports as used space.
# Read-only: it only scans. Run it elevated so the MFT reader is used:
#   Start-Process powershell -Verb RunAs -ArgumentList '-NoProfile -ExecutionPolicy Bypass -File <path to disktree>\verify.ps1'
# Output: target\verify.log (and the console).
param([string[]]$Drives = @('C:', 'D:', 'E:'), [switch]$NoPause)

$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$cli = Join-Path $root 'target\release\disktree-cli.exe'
$log = Join-Path $root 'target\verify.log'
if (-not (Test-Path $cli)) { throw "Build first: cargo build --release" }

$out = @("disktree verify  $(Get-Date -Format 'yyyy-MM-dd HH:mm:ss')")
foreach ($d in $Drives) {
    $out += ''
    $out += "===== $d ====="
    $out += (& $cli $d --top 5 2>&1 | ForEach-Object { "$_" })
}
[IO.File]::WriteAllLines($log, $out, (New-Object Text.UTF8Encoding($false)))
$out | Select-String -Pattern '^(=====|mode|time|on disk|windows|difference|note)' | ForEach-Object { $_.Line }
Write-Host "`nFull log: $log"
if (-not $NoPause -and $Host.Name -eq 'ConsoleHost') { Read-Host 'Press Enter to close' | Out-Null }
