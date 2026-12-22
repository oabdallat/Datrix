#!/usr/bin/env bash
# Usage: make-deb.sh <version> <path to datrix-app binary> <output dir>
# Builds datrix-<version>-linux-amd64.deb (Debian, Ubuntu and derivatives) from an already built binary.
# Needs dpkg-deb, objdump (binutils), desktop-file-validate and appstreamcli.
set -euo pipefail
v=$1; bin=$2; out=$3
here=$(cd "$(dirname "$0")" && pwd); root=$here/../..
desktop-file-validate "$here/datrix.desktop"
mkdir -p "$out"
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
d=$work/datrix; share=$d/usr/share

install -Dm755 "$bin" "$d/usr/bin/datrix"
install -Dm644 "$here/datrix.desktop" "$share/applications/datrix.desktop"
install -Dm644 "$here/io.github.oabdallat.Datrix.metainfo.xml" "$share/metainfo/io.github.oabdallat.Datrix.metainfo.xml"
# Not /usr/share/swcatalog: App Center only sees folders a stock Ubuntu has.
mkdir -p "$d/var/lib/swcatalog/yaml"
bash "$here/make-catalog.sh" "$d/var/lib/swcatalog/yaml/datrix.yml"
chmod 644 "$d/var/lib/swcatalog/yaml/datrix.yml"
for s in 16 24 32 48 64 128 256 512; do
  install -Dm644 "$root/crates/datrix-app/assets/brand/kit/png/icon-$s.png" "$share/icons/hicolor/${s}x$s/apps/datrix.png"
done
install -Dm644 "$root/crates/datrix-app/assets/brand/kit/icon.svg" "$share/icons/hicolor/scalable/apps/datrix.svg"
install -Dm644 "$root/LICENSE" "$share/doc/datrix/copyright"
install -Dm644 "$root/THIRD_PARTY.md" "$share/doc/datrix/THIRD_PARTY.md"

# The newest glibc symbol the binary uses is the oldest glibc it runs on.
glibc=$(objdump -T "$bin" | grep -oE 'GLIBC_[0-9.]+' | sort -Vu | tail -1 | cut -d_ -f2)
[ -n "$glibc" ] || { echo "no glibc version found in $bin" >&2; exit 1; }

# The libraries after libgcc-s1 are dlopen()ed at runtime (wgpu, winit, keyring), so no tool can derive them from the
# binary; make-rpm.sh lists the same ones by soname. unixodbc is what the ODBC driver plugin links.
# '~' sorts before the release (0.1.0~alpha < 0.1.0), as a pre-release should.
mkdir "$d/DEBIAN"
cat > "$d/DEBIAN/control" <<C
Package: datrix
Version: ${v//-/\~}
Architecture: amd64
Maintainer: Osama Abdallat <12846284+oabdallat@users.noreply.github.com>
Installed-Size: $(du -sk "$d/usr" | cut -f1)
Section: database
Priority: optional
Homepage: https://github.com/oabdallat/datrix-releases
Depends: libc6 (>= $glibc), libgcc-s1, libvulkan1, libegl1, libwayland-client0, libwayland-egl1, libxkbcommon0, libx11-6, libx11-xcb1, libxcursor1, libxi6, libxkbcommon-x11-0, libdbus-1-3
Recommends: mesa-vulkan-drivers, libgl1-mesa-dri, libodbc2, openssh-client, xdg-desktop-portal
Description: Desktop database client
 Datrix is a desktop database client. SQLite is built in; drivers for
 PostgreSQL, MySQL/MariaDB, Redis/Valkey, Elasticsearch/OpenSearch, MongoDB, ODBC and
 JDBC are installed from inside the app.
C
dpkg-deb --root-owner-group -Zxz --build "$d" "$out/datrix-$v-linux-amd64.deb"
