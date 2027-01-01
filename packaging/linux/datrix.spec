# The COPR package, built from source. .copr/Makefile fills in the version and vendors the crates. The .rpm on the
# GitHub release is another package, made from the release binary by make-rpm.sh: keep the dependencies in step.
%global appid io.github.oabdallat.Datrix
# The release profile strips the binary: there is nothing for a debuginfo package.
%global debug_package %{nil}

Name:           datrix
Version:        @VERSION@
Release:        1%{?dist}
Summary:        A database client
# Datrix: GPL-3.0-or-later. The rest: the crates linked into it, and the bundled fonts (OFL-1.1) and icons (ISC, CC0-1.0).
License:        GPL-3.0-or-later AND MIT AND Apache-2.0 AND (MIT OR Apache-2.0) AND BSD-2-Clause AND BSD-3-Clause AND CC0-1.0 AND CDLA-Permissive-2.0 AND ISC AND MPL-2.0 AND OFL-1.1 AND Unicode-3.0 AND Zlib
URL:            https://github.com/oabdallat/Datrix
Source0:        %{name}-%{version}.tar.gz
Source1:        %{name}-%{version}-vendor.tar.gz
# The signed catalog has Linux drivers for x86_64 only.
ExclusiveArch:  x86_64

BuildRequires:  appstream
BuildRequires:  cargo
BuildRequires:  desktop-file-utils
BuildRequires:  gcc
BuildRequires:  rust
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

%description
Datrix is a desktop database client. SQLite is built in; drivers for DuckDB, PostgreSQL,
MySQL/MariaDB, Redis/Valkey, Elasticsearch/OpenSearch, MongoDB, ODBC and JDBC are installed from inside the app.

%prep
%autosetup -a1
# Appended: the repo has settings of its own there.
cat >> .cargo/config.toml << 'TOML'

[source.crates-io]
replace-with = "vendored"
[source.vendored]
directory = "vendor"
TOML

%build
# The same settings as the release build in release.yml. The key is the public half of the catalog's signing key (the
# repo variable DATRIX_PUBLISHER_KEY): change both together.
export DATRIX_PUBLISHER_KEY=5879cacbcb6730279c900db6a52718200c3e31f3fb82fd389e8aebbeb768b761
export DATRIX_CATALOG_URL=%{url}/releases/latest/download/catalog.json
# Fedora's flags keep full debug information, which this package would only throw away.
export RUSTFLAGS="%{?build_rustflags} -Cdebuginfo=0 -Cstrip=symbols"
cargo build --release --locked --offline -p datrix-app
bash packaging/linux/make-catalog.sh datrix.yml

# The tests run in the repo's CI.
%check
desktop-file-validate packaging/linux/datrix.desktop
target/release/datrix-app --version | grep -F "$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"

%install
install -Dpm755 target/release/datrix-app %{buildroot}%{_bindir}/datrix
install -Dpm644 -t %{buildroot}%{_datadir}/applications packaging/linux/datrix.desktop
install -Dpm644 -t %{buildroot}%{_metainfodir} packaging/linux/%{appid}.metainfo.xml
install -Dpm644 -t %{buildroot}%{_datadir}/swcatalog/yaml datrix.yml
kit=crates/datrix-app/assets/brand/kit
for s in 16 24 32 48 64 128 256 512; do
  install -Dpm644 $kit/png/icon-$s.png %{buildroot}%{_datadir}/icons/hicolor/${s}x${s}/apps/datrix.png
done
install -Dpm644 $kit/icon.svg %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/datrix.svg

%files
%license LICENSE
%doc README.md THIRD_PARTY.md
%{_bindir}/datrix
%{_datadir}/applications/datrix.desktop
%{_metainfodir}/%{appid}.metainfo.xml
%{_datadir}/swcatalog/yaml/datrix.yml
%{_datadir}/icons/hicolor/*/apps/datrix.*
