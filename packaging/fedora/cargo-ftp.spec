# Built by tools/build-packages.sh, which stages a release binary and the
# files from tools/install-data.sh into Source0 and defines pkgversion from
# Cargo.toml (1.0.0-beta.1 as 1.0.0~beta.1, which sorts before 1.0.0).
#
#   rpmbuild -bb --define "pkgversion 1.0.0" cargo-ftp.spec
#   rpmbuild -bb --define "pkgversion 1.0.0~beta.1" --with beta cargo-ftp.spec
#
# --with beta makes the beta package: cargo-ftp-beta, with its own binary,
# app ID and repository file, so it installs beside the stable package.
%bcond_with beta

%if %{with beta}
%global appid co.hyprlab.Cargo.Beta
%global binary cargo-ftp-beta
%global domain cargo-ftp-beta
%global repofile cargo-beta
%else
%global appid co.hyprlab.Cargo
%global binary cargo-ftp
%global domain cargo-ftp
%global repofile cargo
%endif

# The payload is a binary built outside rpmbuild, with no debug info to
# extract; its symbol table stays for crash reports.
%global debug_package %{nil}

Name:           %{binary}
Version:        %{pkgversion}
Release:        1%{?dist}
Summary:        File transfer client for FTP, FTPS, SFTP, WebDAV and S3
License:        AGPL-3.0-or-later
URL:            https://cargo.hyprlab.co
Source0:        %{name}-%{version}-bin.tar

# The binary uses libadwaita 1.7 API; the automatic dependency names only
# the library's soname.
Requires:       libadwaita%{?_isa} >= 1.7
# Passwords are kept through the Secret Service D-Bus API.
Recommends:     gnome-keyring
# The space bar previews files with Sushi over D-Bus.
Recommends:     sushi

%description
Cargo is a file transfer client for the GNOME desktop: FTP, FTPS, SFTP,
WebDAV and S3, with local files on the left, the server on the right, a
transfer queue, a console of every command, Synchronize and remote editing.
%if %{with beta}

This is the beta. It installs beside the stable release and shares its
sites and settings.
%endif

%prep
%setup -q -n %{name}-%{version}-bin

%install
install -Dm755 %{binary} %{buildroot}%{_bindir}/%{binary}
# The dnf repository on cargo.hyprlab.co, the same file the site serves at
# /rpm/%{repofile}.repo: a package installed from a download then updates
# with the rest of the system. noreplace keeps a user's own edits on upgrade.
install -Dm644 %{repofile}.repo %{buildroot}%{_sysconfdir}/yum.repos.d/%{repofile}.repo
# Launcher, metainfo, icons and message catalogues, from
# tools/install-data.sh.
mkdir -p %{buildroot}%{_datadir}
cp -a share/. %{buildroot}%{_datadir}/
# The message catalogues, when there are any, and the binary: rpmbuild
# refuses an empty list, which is what find_lang gives before the first
# translation.
%find_lang %{domain} || : > %{domain}.lang
echo %{_bindir}/%{binary} >> %{domain}.lang

%files -f %{domain}.lang
%license LICENSE
%config(noreplace) %{_sysconfdir}/yum.repos.d/%{repofile}.repo
%{_datadir}/applications/%{appid}.desktop
%{_datadir}/metainfo/%{appid}.metainfo.xml
%{_datadir}/icons/hicolor/*/apps/%{appid}.png
%{_datadir}/icons/hicolor/scalable/apps/%{appid}.svg
%{_datadir}/icons/hicolor/symbolic/apps/%{appid}-symbolic.svg

%changelog
* Tue Dec 29 2026 Hyprlab <hyprlab@proton.me> - 1.4.3~beta.1-1
- Update to 1.4.3-beta.1

* Tue Dec 29 2026 Hyprlab <hyprlab@proton.me> - 1.4.2-1
- Update to 1.4.2

* Sun Dec 27 2026 Hyprlab <hyprlab@proton.me> - 1.4.1-1
- Update to 1.4.1

* Fri Dec 25 2026 Hyprlab <hyprlab@proton.me> - 1.4.0-1
- Update to 1.4.0

* Sat Dec 12 2026 Hyprlab <hyprlab@proton.me> - 1.3.0-1
- Update to 1.3.0

* Thu Dec 10 2026 Hyprlab <hyprlab@proton.me> - 1.2.0-1
- Update to 1.2.0

* Wed Dec 09 2026 Hyprlab <hyprlab@proton.me> - 1.1.1-1
- Update to 1.1.1

* Tue Dec 08 2026 Hyprlab <hyprlab@proton.me> - 1.1.0-1
- Update to 1.1.0

* Tue Dec 08 2026 Hyprlab <hyprlab@proton.me> - 1.1.0~beta.1-1
- Update to 1.1.0-beta.1

* Mon Dec 07 2026 Hyprlab <hyprlab@proton.me> - 1.0.2-1
- Update to 1.0.2

* Mon Dec 07 2026 Hyprlab <hyprlab@proton.me> - 1.0.2~beta.1-1
- Update to 1.0.2-beta.1

* Mon Dec 07 2026 Hyprlab <hyprlab@proton.me> - 1.0.1-1
- Update to 1.0.1

* Mon Dec 07 2026 Hyprlab <hyprlab@proton.me> - 1.0.1~beta.1-1
- Update to 1.0.1-beta.1

* Mon Dec 07 2026 Hyprlab <hyprlab@proton.me> - 1.0.0-1
- Update to 1.0.0

* Mon Dec 07 2026 Hyprlab <hyprlab@proton.me> - 1.0.0~beta.3-1
- Update to 1.0.0-beta.3

* Fri Dec 04 2026 Hyprlab <hyprlab@proton.me> - 1.0.0~beta.2-1
- Update to 1.0.0-beta.2

* Thu Dec 03 2026 Hyprlab <hyprlab@proton.me> - 1.0.0~beta.1-1
- First package
