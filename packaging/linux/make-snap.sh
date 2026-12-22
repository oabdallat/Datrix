#!/usr/bin/env bash
# Usage: make-snap.sh <version> <path to datrix-app binary> <output dir>
# Builds datrix-<version>-linux-amd64.snap from an already built binary. Needs podman or docker: Canonical's snapcraft
# image does the build. Nothing is uploaded; see "Snap Store" in docs/RELEASING.md.
set -euo pipefail
v=$1; bin=$2; out=$3
here=$(cd "$(dirname "$0")" && pwd); root=$here/../..
mkdir -p "$out"
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
f=$work/files; share=$f/usr/share
install -Dm755 "$bin" "$f/usr/bin/datrix"
for s in 16 24 32 48 64 128 256 512; do
  install -Dm644 "$root/crates/datrix-app/assets/brand/kit/png/icon-$s.png" "$share/icons/hicolor/${s}x$s/apps/datrix.png"
done
install -Dm644 "$root/LICENSE" "$share/doc/datrix/copyright"
install -Dm644 "$root/THIRD_PARTY.md" "$share/doc/datrix/THIRD_PARTY.md"
# Inside a snap the icon is found by path, not by its theme name.
install -d "$share/applications"
sed 's|^Icon=.*|Icon=${SNAP}/usr/share/icons/hicolor/512x512/apps/datrix.png|' "$here/datrix.desktop" > "$share/applications/datrix.desktop"
mkdir "$work/snap"
sed "s|@VERSION@|$v|" "$here/snap/snapcraft.yaml" > "$work/snap/snapcraft.yaml"
tool=$(command -v podman || command -v docker)
# The image (8.14.5) keeps the extension files where its own snapcraft does not look: link them.
"$tool" run --rm --security-opt label=disable -v "$work:/project" -w /project --entrypoint /bin/bash ghcr.io/canonical/snapcraft:8_core24 -c \
  'e=/usr/share/snapcraft/extensions; [ -e $e/desktop ] || { mkdir -p $e && ln -s /usr/lib/python3*/site-packages/extensions/desktop $e/desktop; }
   apt-get update -qq && snapcraft pack --destructive-mode'
cp "$work"/datrix_*.snap "$out/datrix-$v-linux-amd64.snap"
