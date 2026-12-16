# Builds disktree's Windows installer, target\dist\disktree-<version>-setup.exe, with Inno Setup
# (https://jrsoftware.org/isinfo.php; ISCC.exe on PATH or in its default folders).
# It packs the exes release.ps1 left in target\dist, so run release.ps1 first, or pass -Build.
#   powershell -NoProfile -ExecutionPolicy Bypass -File packaging\windows\build-installer.ps1 [-Build]
param([switch]$Build)
$ErrorActionPreference = 'Stop'
$root = Resolve-Path (Join-Path $PSScriptRoot '..\..')
if ($Build) {
    & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $root 'release.ps1')
    if ($LASTEXITCODE -ne 0) { throw "release.ps1 failed ($LASTEXITCODE)" }
}
$dist = Join-Path $root 'target\dist'
foreach ($name in 'disktree.exe', 'disktree-cli.exe') {
    if (-not (Test-Path (Join-Path $dist $name))) { throw "$name is not in ${dist}: run release.ps1 first (or pass -Build)" }
}
$version = (Select-String -Path (Join-Path $root 'Cargo.toml') -Pattern '^version = "(.+)"' | Select-Object -First 1).Matches[0].Groups[1].Value

$iscc = (Get-Command ISCC.exe -ErrorAction SilentlyContinue).Source
if (-not $iscc) {
    $iscc = @('Inno Setup 7', 'Inno Setup 6') | ForEach-Object {
        Join-Path $env:LOCALAPPDATA "Programs\$_\ISCC.exe"
        Join-Path ${env:ProgramFiles(x86)} "$_\ISCC.exe"
        Join-Path $env:ProgramFiles "$_\ISCC.exe"
    } | Where-Object { Test-Path $_ } | Select-Object -First 1
}
if (-not $iscc) { throw 'ISCC.exe (Inno Setup) not found' }

& $iscc /Q "/DAppVersion=$version" "/DDistDir=$dist" "/DOutDir=$dist" (Join-Path $PSScriptRoot 'disktree.iss')
if ($LASTEXITCODE -ne 0) { throw "ISCC failed ($LASTEXITCODE)" }
$setup = Join-Path $dist "disktree-$version-setup.exe"
'{0}  {1:N1} MB  sha256 {2}' -f (Split-Path $setup -Leaf), ((Get-Item $setup).Length / 1MB), (Get-FileHash $setup -Algorithm SHA256).Hash.ToLower()
