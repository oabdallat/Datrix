#!/usr/bin/env bash
# Usage: make-catalog.sh <output .yml>
# Writes the AppStream catalog that the .deb and .rpm install. KDE Discover and Ubuntu's App Center list an installed
# app only if a catalog names its package; distro repositories publish one, a package downloaded from GitHub must
# bring its own. Made from the metainfo file, so the texts live in one place. Needs appstreamcli.
set -euo pipefail
out=$1; here=$(cd "$(dirname "$0")" && pwd)
appstreamcli validate --no-net "$here/io.github.oabdallat.Datrix.metainfo.xml"
appstreamcli convert "$here/io.github.oabdallat.Datrix.metainfo.xml" "$out"
# Neither store finds the icon by its theme name: Discover takes the installed file, App Center (a sandboxed snap that
# cannot see it) the URL. Installed copies keep using that URL: never move or rename that file.
sed -i -e '/^Version:/a Origin: datrix' -e '/^ID:/a Package: datrix' -e '/^  stock: datrix$/c\
  local:\
  - name: /usr/share/icons/hicolor/scalable/apps/datrix.svg\
    width: 128\
    height: 128\
  remote:\
  - url: https://raw.githubusercontent.com/oabdallat/Datrix/main/crates/datrix-app/assets/brand/kit/png/icon-512.png\
    width: 512\
    height: 512' "$out"
# App Center drops its whole Debian package list over one bad catalog: stop if a line above no longer matched.
for line in '^Origin: datrix$' '^Package: datrix$' '^  remote:$'; do
  [ "$(grep -c "$line" "$out")" = 1 ] || { echo "unexpected appstreamcli output, no single '$line' in $out" >&2; exit 1; }
done
