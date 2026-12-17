# RPM spec for KeepassGTK.
#
# This spec is driven by scripts/build-rpm.sh, which stages the payload with
# scripts/package-common.sh and passes the following defines:
#
#   _stage_dir   installation staging tree (defaults to the SOURCES/stage dir)
#   app_version  version taken from Cargo.toml (defaults to the value below)
#   app_arch     architecture reported by uname (defaults to x86_64)
#
# Building it directly with `rpmbuild -bb` requires the staging tree to exist;
# prefer ./scripts/build-rpm.sh.

%{!?app_version: %global app_version 0.1.0}
%{!?app_arch: %global app_arch x86_64}
%{!?_stage_dir: %global _stage_dir %{_sourcedir}/stage}

Name:           keepassgtk
Version:        %{app_version}
Release:        1%{?dist}
Summary:        Password manager with a LibAdwaita interface

License:        LGPL-2.1-or-later
URL:            https://github.com/keepassgtk/keepassgtk
BuildArch:      %{app_arch}

# hicolor-icon-theme provides the icon theme directories referenced by the
# desktop entry; curl is executed at runtime to download favicons. libsodium is
# loaded with dlopen for browser integration, so it is not an ELF dependency
# and has to be listed explicitly.
Requires:       hicolor-icon-theme
Requires:       curl
Requires:       libsodium

%description
KeepassGTK is a password manager written in Rust with a GTK4/LibAdwaita
interface. It opens KeePass 2 (KDBX 4) databases, supports TOTP tokens
(including Aegis/andOTP/FreeOTP/Bitwarden/2FAS imports), browser integration
through a native messaging host, KeePassXC-compatible passkeys, a Secret
Service provider and a GNOME Shell Quick Settings extension.

%prep

%build

%install
rm -rf "%{buildroot}"
mkdir -p "%{buildroot}"
cp -a "%{_stage_dir}/." "%{buildroot}/"

%files
%license /usr/share/licenses/keepassgtk/LICENSE
/usr/bin/keepassgtk
/usr/bin/keepassgtk-proxy
/usr/share/applications/io.github.keepassgtk.KeepassGTK.desktop
/usr/share/dbus-1/services/io.github.keepassgtk.KeepassGTK.service
/usr/share/metainfo/io.github.keepassgtk.KeepassGTK.metainfo.xml
/usr/share/icons/hicolor
/usr/share/gnome-shell/extensions/keepassgtk@keepassgtk.github.io
%{_datadir}/locale/*/LC_MESSAGES/keepassgtk.mo

%changelog
* Tue Dec 15 2026 KeepassGTK Developers <dev@keepassgtk> - %{app_version}-1
- Initial RPM packaging.
