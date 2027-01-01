%global debug_package %{nil}
# Avoid generating full Rust debug data that would be stripped from the RPM.
%global rustflags_debuginfo 0

Name:           pantry
Version:        %{upstream_version}
Release:        1%{?dist}
Summary:        Persistent desktop shelves for X11 and Wayland
# MIT covers the application. The package also ships dependency code and assets.
License:        MIT AND Apache-2.0 AND BSD-2-Clause AND BSD-3-Clause AND ISC AND Unicode-3.0 AND Zlib AND CC-BY-4.0 AND CDLA-Permissive-2.0 AND MPL-2.0 AND bzip2-1.0.6
URL:            https://ovenl.ing/pantry/
Source0:        %{name}-%{version}.tar.gz
ExclusiveArch:  x86_64
BuildRequires:  gcc gcc-c++ make pkgconf-pkg-config python3
BuildRequires:  libavif-devel >= 1.2
BuildRequires:  fontconfig-devel wayland-devel libxkbcommon-devel libglvnd-devel
BuildRequires:  libX11-devel libXcursor-devel libXi-devel libXrandr-devel libXrender-devel libXfixes-devel
Requires:       libwayland-client libwayland-cursor libxkbcommon libglvnd-egl libglvnd-glx
Requires:       libX11 libX11-xcb libxcb libxkbcommon-x11 libXcursor libXi libXrandr libXrender libXfixes dejavu-sans-fonts

%description
Organize files, links, images and text on persistent drag-and-drop shelves.
Includes a settings application and optional desktop integrations.

%prep
%setup -q

%build
cargo build --frozen --release --workspace --bins

%install
bash packaging/install-native.sh "%{buildroot}" "%{_libdir}"

%check
cargo test --frozen --release -p pantry-core -p pantry-transfer -- --test-threads=1

%files
%license %{_docdir}/%{name}/copyright
%license %{_docdir}/%{name}/THIRD-PARTY-NOTICES.txt
%license %{_docdir}/%{name}/ovenling-hotkeys-LICENSE
%license %{_docdir}/%{name}/xx-hotkey-v1.xml
%license %{_docdir}/%{name}/Lucide.txt
%license %{_docdir}/%{name}/Material-Icons.txt
%license %{_docdir}/%{name}/Twemoji-NOTICE.txt
%license %{_docdir}/%{name}/Twemoji-LICENSE-GRAPHICS
%{_bindir}/pantry
%{_bindir}/pantry-browser-host
%{_libdir}/mozilla/native-messaging-hosts/ing.ovenl.pantry.json
%{_prefix}/lib/systemd/user/ing.ovenl.pantry.service
%{_prefix}/lib/systemd/user/graphical-session.target.wants/ing.ovenl.pantry.service
%{_datadir}/applications/ing.ovenl.pantry.settings.desktop
%{_datadir}/icons/hicolor/*/apps/ing.ovenl.pantry.png
%{_datadir}/gnome-shell/extensions/ing.ovenl.pantry/
%{_datadir}/bash-completion/completions/pantry
%{_datadir}/fish/vendor_completions.d/pantry.fish
%{_datadir}/zsh/site-functions/_pantry
