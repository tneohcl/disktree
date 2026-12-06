#!/usr/bin/env bash
# Build disktree-<version>-x86_64.AppImage from the current checkout.
#
#   git clone --depth 1 --branch vX.Y.Z https://github.com/tneohcl/disktree.git
#   cd disktree && packaging/appimage/build.sh
#
# Build on a machine with an old glibc: an AppImage runs against the glibc of
# the machine it runs on, and the README promises glibc 2.30 or newer. The
# script stops if the binaries need more than MAX_GLIBC (default 2.30); set
# ALLOW_NEW_GLIBC=1 to build anyway (for a local test, not for a release).
#
# The window loads Wayland, X11 and GL from the host, so nothing is bundled.
# appimagetool is downloaded once, pinned, and checked against the digest
# GitHub publishes for that release.
set -euo pipefail

TOOL_VERSION=1.9.1
TOOL_SHA256=ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0
TOOL_URL="https://github.com/AppImage/appimagetool/releases/download/${TOOL_VERSION}/appimagetool-x86_64.AppImage"
MAX_GLIBC="${MAX_GLIBC:-2.30}"
APP_ID=io.github.tneohcl.Disktree

cd "$(dirname "$0")/../.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
out="disktree-${version}-x86_64.AppImage"
work=target/appimage

cargo build --release --locked

mkdir -p "$work"
tool="$work/appimagetool-${TOOL_VERSION}"
if ! { [ -f "$tool" ] && echo "$TOOL_SHA256  $tool" | sha256sum -c --status -; }; then
    curl -fsSL -o "$tool" "$TOOL_URL"
    echo "$TOOL_SHA256  $tool" | sha256sum -c -
fi
chmod +x "$tool"

appdir="$work/AppDir"
rm -rf "$appdir"
mkdir -p "$appdir/usr/bin" "$appdir/usr/share/metainfo"
cp target/release/disktree target/release/disktree-cli "$appdir/usr/bin/"
cp "data/$APP_ID.desktop" "data/$APP_ID.png" "$appdir/"
cp "data/$APP_ID.metainfo.xml" "$appdir/usr/share/metainfo/"
ln -s usr/bin/disktree "$appdir/AppRun"

for b in disktree disktree-cli; do
    need=$(objdump -T "$appdir/usr/bin/$b" | grep -o 'GLIBC_[0-9.]*' | sed 's/GLIBC_//' | sort -Vu | tail -1)
    echo "$b needs glibc $need"
    if [ "$(printf '%s\n%s\n' "$need" "$MAX_GLIBC" | sort -V | tail -1)" != "$MAX_GLIBC" ]; then
        echo "$b needs glibc $need, newer than $MAX_GLIBC. Build on an older distribution." >&2
        [ "${ALLOW_NEW_GLIBC:-}" = 1 ] || exit 1
    fi
done

ARCH=x86_64 "$tool" --appimage-extract-and-run "$appdir" "$out"
ls -l "$out"
sha256sum "$out"
