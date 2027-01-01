#!/usr/bin/env bash
# Usage: make-rpm.sh <version> <path to datrix-app binary> <output dir>
# Builds datrix-<version>-linux-x86_64.rpm (Fedora, RHEL and other RPM distros) from an already built binary.
# Needs rpmbuild, desktop-file-validate and appstreamcli (Fedora: `dnf install rpm-build desktop-file-utils appstream`). Run it on an RPM
# distro (CI uses a Fedora container): rpmbuild reads the binary's shared libraries there and turns them into
# the package's Requires, so `dnf install` pulls in what is missing.
set -euo pipefail
v=$1; bin=$2; out=$3
here=$(cd "$(dirname "$0")" && pwd); root=$here/../..
mkdir -p "$out"; out=$(cd "$out" && pwd); bin=$(cd "$(dirname "$bin")" && pwd)/$(basename "$bin")
desktop-file-validate "$here/datrix.desktop"

# RPM versions cannot contain '-'. '~' sorts before the release (0.0.1~alpha < 0.0.1), as a pre-release should.
rv=${v//-/\~}
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
src=$work/src; mkdir -p "$src"
cp "$bin" "$src/datrix"
cp "$here/datrix.desktop" "$here/io.github.oabdallat.Datrix.metainfo.xml" "$root/LICENSE" "$root/THIRD_PARTY.md" "$src/"
cp "$root"/crates/datrix-app/assets/brand/kit/png/icon-{16,24,32,48,64,128,256,512}.png "$src/"
cp "$root/crates/datrix-app/assets/brand/kit/icon.svg" "$src/datrix.svg"
bash "$here/make-catalog.sh" "$src/datrix.yml"

cat > "$work/datrix.spec" <<SPEC
Name:           datrix
Version:        $rv
Release:        1
Summary:        A database client
License:        GPL-3.0-or-later
URL:            https://github.com/oabdallat/Datrix
ExclusiveArch:  x86_64
# Keep the dependencies in step with datrix.spec (COPR).
# rpmbuild only sees the libraries the binary links (glibc). The GPU, windowing and keyring libraries are
# dlopen()ed at runtime (wgpu, winit, keyring), so require them by soname: a minimal install has none of them.
Requires:       libvulkan.so.1()(64bit)
Requires:       libEGL.so.1()(64bit)
Requires:       libwayland-client.so.0()(64bit)
Requires:       libwayland-egl.so.1()(64bit)
Requires:       libxkbcommon.so.0()(64bit)
Requires:       libX11.so.6()(64bit)
Requires:       libX11-xcb.so.1()(64bit)
Requires:       libXcursor.so.1()(64bit)
Requires:       libXi.so.6()(64bit)
Requires:       libxkbcommon-x11.so.0()(64bit)
Requires:       libdbus-1.so.3()(64bit)
# The GPU drivers behind those loaders (wgpu falls back from Vulkan to GL).
Recommends:     mesa-vulkan-drivers
Recommends:     mesa-dri-drivers
# Used by the ODBC driver plugin, SSH tunnels and the file dialogs.
Recommends:     libodbc.so.2()(64bit)
Recommends:     openssh-clients
Recommends:     xdg-desktop-portal
# The binary is prebuilt and already stripped: there is nothing for a debuginfo package.
%global debug_package %{nil}

%description
Datrix is a desktop database client. SQLite is built in; drivers for DuckDB, PostgreSQL,
MySQL/MariaDB, Redis/Valkey, Elasticsearch/OpenSearch, MongoDB, ODBC and JDBC are installed from inside the app.

%install
install -Dm755 $src/datrix %{buildroot}%{_bindir}/datrix
install -Dm644 $src/datrix.desktop %{buildroot}%{_datadir}/applications/datrix.desktop
for s in 16 24 32 48 64 128 256 512; do
  install -Dm644 $src/icon-\$s.png %{buildroot}%{_datadir}/icons/hicolor/\${s}x\${s}/apps/datrix.png
done
install -Dm644 $src/datrix.svg %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/datrix.svg
install -Dm644 $src/io.github.oabdallat.Datrix.metainfo.xml %{buildroot}%{_datadir}/metainfo/io.github.oabdallat.Datrix.metainfo.xml
install -Dm644 $src/datrix.yml %{buildroot}%{_datadir}/swcatalog/yaml/datrix.yml
install -Dm644 $src/LICENSE %{buildroot}%{_licensedir}/datrix/LICENSE
install -Dm644 $src/THIRD_PARTY.md %{buildroot}%{_docdir}/datrix/THIRD_PARTY.md

%files
%license %{_licensedir}/datrix/LICENSE
%doc %{_docdir}/datrix/THIRD_PARTY.md
%{_bindir}/datrix
%{_datadir}/applications/datrix.desktop
%{_datadir}/metainfo/io.github.oabdallat.Datrix.metainfo.xml
%{_datadir}/swcatalog/yaml/datrix.yml
%{_datadir}/icons/hicolor/*/apps/datrix.*

%changelog
* $(LC_ALL=C date -u '+%a %b %d %Y') Datrix release <noreply@github.com> - $rv-1
- Datrix $v
SPEC

rpmbuild -bb --define "_topdir $work/rpmbuild" "$work/datrix.spec"
cp "$work"/rpmbuild/RPMS/x86_64/datrix-*.rpm "$out/datrix-$v-linux-x86_64.rpm"
echo "$out/datrix-$v-linux-x86_64.rpm"
