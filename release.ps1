# Builds the exes for a GitHub release into target\dist\, without this PC's
# paths in them. Rust embeds source paths (for panic messages), and those
# include the user folder (C:\Users\<name>\.cargo\...) and the project folder;
# --remap-path-prefix replaces them with neutral names. The build fails if any
# such path is still in an exe. Only builds; uploads nothing.
#   powershell -NoProfile -ExecutionPolicy Bypass -File release.ps1
$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
$rustupHome = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { Join-Path $env:USERPROFILE '.rustup' }

# RUSTFLAGS replaces the rustflags in .cargo\config.toml, so +crt-static is
# repeated here (the exe must run without the Visual C++ Redistributable).
$flags = @(
    '-C', 'target-feature=+crt-static',
    "--remap-path-prefix=$cargoHome=cargo",
    "--remap-path-prefix=$rustupHome=rustup",
    "--remap-path-prefix=$root=disktree",
    "--remap-path-prefix=$env:USERPROFILE=home"
)
$env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]0x1f
try {
    # Remove the previous exes first: if the build writes elsewhere (CARGO_BUILD_TARGET set,
    # say), the copy below then fails instead of recording old exes under the new version.
    foreach ($name in 'disktree.exe', 'disktree-cli.exe') {
        Remove-Item (Join-Path $root "target\dist-build\release\$name") -ErrorAction SilentlyContinue
    }
    & cargo build --release --bins --locked --manifest-path (Join-Path $root 'Cargo.toml') --target-dir (Join-Path $root 'target\dist-build')
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed ($LASTEXITCODE)" }
} finally {
    Remove-Item Env:CARGO_ENCODED_RUSTFLAGS
}

$dist = Join-Path $root 'target\dist'
New-Item -ItemType Directory -Force $dist | Out-Null
$leaks = @([regex]::Escape($env:USERPROFILE), [regex]::Escape($root), '\\Users\\') -join '|'
$version = (Select-String -Path (Join-Path $root 'Cargo.toml') -Pattern '^\s*version\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches.Groups[1].Value
# release-info.txt records which version these exes are and their hashes, so the installer
# build (packaging\windows\build-installer.ps1) can refuse stale or swapped exes.
$info = @("version $version")
foreach ($name in 'disktree.exe', 'disktree-cli.exe') {
    $exe = Join-Path $root "target\dist-build\release\$name"
    if (-not (Test-Path $exe)) { throw "$name was not built into target\dist-build\release (is CARGO_BUILD_TARGET set?)" }
    $text = [Text.Encoding]::GetEncoding(28591).GetString([IO.File]::ReadAllBytes($exe))
    $found = [regex]::Matches($text, $leaks, 'IgnoreCase').Count
    if ($found) { throw "$name still contains $found local path(s); not copied to target\dist" }
    Copy-Item $exe $dist -Force
    $hash = (Get-FileHash (Join-Path $dist $name) -Algorithm SHA256).Hash.ToLower()
    '{0,-18} {1,6:N1} MB  sha256 {2}' -f $name, ((Get-Item $exe).Length / 1MB), $hash
    $info += "$hash  $name"
}
[IO.File]::WriteAllLines((Join-Path $dist 'release-info.txt'), [string[]]$info)
"Ready in $dist (disktree $version)"
