#!/usr/bin/env bash
# Usage: make-appimage.sh <version> <path to datrix-app binary> <output dir>
# Builds datrix-<version>-linux-x86_64.AppImage.
set -euo pipefail
v=$1; bin=$2; out=$3
here=$(cd "$(dirname "$0")" && pwd); root=$here/../..
work=$(mktemp -d); dir=$work/Datrix.AppDir
mkdir -p "$dir/usr/bin" "$dir/usr/share/doc/datrix" "$out"
cp "$bin" "$dir/usr/bin/datrix"; chmod +x "$dir/usr/bin/datrix"
cp "$root/LICENSE" "$root/THIRD_PARTY.md" "$dir/usr/share/doc/datrix/"
cp "$root/crates/datrix-app/assets/brand/kit/png/icon-256.png" "$dir/datrix.png"
cat > "$dir/datrix.desktop" <<D
[Desktop Entry]
Type=Application
Name=Datrix
Comment=A database client
Exec=datrix
Icon=datrix
Categories=Development;Database;
Terminal=false
D
printf '#!/bin/sh\nexec "$(dirname "$(readlink -f "$0")")/usr/bin/datrix" "$@"\n' > "$dir/AppRun"; chmod +x "$dir/AppRun"

# appimagetool is pinned by hash: a changed download is refused.
tool=$work/appimagetool
curl -fsSL -o "$tool" https://github.com/AppImage/appimagetool/releases/download/1.9.0/appimagetool-x86_64.AppImage
echo "46fdd785094c7f6e545b61afcfb0f3d98d8eab243f644b4b17698c01d06083d1  $tool" | sha256sum -c -
chmod +x "$tool"
# --appimage-extract-and-run: CI runners have no FUSE.
ARCH=x86_64 "$tool" --appimage-extract-and-run "$dir" "$out/datrix-$v-linux-x86_64.AppImage"
