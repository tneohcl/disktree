# Builds disktree's Windows installer, target\dist\disktree-<version>-setup.exe, with Inno Setup
# 6.3 or newer (https://jrsoftware.org/isinfo.php; 7 is preferred when both are installed).
# It packs the exes release.ps1 left in target\dist, and checks them against the
# release-info.txt release.ps1 wrote with them: same version as Cargo.toml, same hashes.
# So run release.ps1 first, or pass -Build. -Iscc picks the compiler explicitly.
#   powershell -NoProfile -ExecutionPolicy Bypass -File packaging\windows\build-installer.ps1 [-Build] [-Iscc <path>]
param([switch]$Build, [string]$Iscc)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
if ($Build) {
    & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $root 'release.ps1')
    if ($LASTEXITCODE -ne 0) { throw "release.ps1 failed ($LASTEXITCODE)" }
}
$m = Select-String -Path (Join-Path $root 'Cargo.toml') -Pattern '^\s*version\s*=\s*"([^"]+)"' | Select-Object -First 1
if (-not $m) { throw 'no version = "..." line in Cargo.toml' }
$version = $m.Matches[0].Groups[1].Value

# The exes must be the ones release.ps1 built for this version.
$dist = Join-Path $root 'target\dist'
$infoFile = Join-Path $dist 'release-info.txt'
if (-not (Test-Path $infoFile)) { throw "no release-info.txt in ${dist}: run release.ps1 first (or pass -Build)" }
$info = Get-Content $infoFile
if ($info[0] -ne "version $version") { throw "target\dist holds '$($info[0])' but Cargo.toml says ${version}: run release.ps1 again (or pass -Build)" }
foreach ($name in 'disktree.exe', 'disktree-cli.exe') {
    $file = Join-Path $dist $name
    if (-not (Test-Path $file)) { throw "$name is not in ${dist}: run release.ps1 first (or pass -Build)" }
    $hash = (Get-FileHash $file -Algorithm SHA256).Hash.ToLower()
    if ($info -notcontains "$hash  $name") { throw "$name in target\dist is not the one release.ps1 recorded: run release.ps1 again (or pass -Build)" }
}

# Prefer Inno Setup 7, then 6, then whatever ISCC.exe is on PATH. ISCC.exe has no version
# resource; disktree.iss itself stops with a clear error on anything older than 6.3.
if (-not $Iscc) {
    $candidates = foreach ($dir in 'Inno Setup 7', 'Inno Setup 6') {
        Join-Path $env:LOCALAPPDATA "Programs\$dir\ISCC.exe"
        Join-Path $env:ProgramFiles "$dir\ISCC.exe"
        Join-Path ${env:ProgramFiles(x86)} "$dir\ISCC.exe"
    }
    $candidates += @(Get-Command ISCC.exe -All -ErrorAction SilentlyContinue | ForEach-Object Source)
    $Iscc = $candidates | Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1
    if (-not $Iscc) { throw 'Inno Setup (ISCC.exe) not found; install 6.3 or newer, or pass -Iscc <path>' }
}
"Compiler: $Iscc"

& $Iscc /Q "/DAppVersion=$version" "/DDistDir=$dist" "/DOutDir=$dist" (Join-Path $PSScriptRoot 'disktree.iss')
if ($LASTEXITCODE -ne 0) { throw "ISCC failed ($LASTEXITCODE)" }
$setup = Join-Path $dist "disktree-$version-setup.exe"
'{0}  {1:N1} MB  sha256 {2}' -f (Split-Path $setup -Leaf), ((Get-Item $setup).Length / 1MB), (Get-FileHash $setup -Algorithm SHA256).Hash.ToLower()
