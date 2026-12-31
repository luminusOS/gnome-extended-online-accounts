Name:           gnome-extended-online-accounts
Version:        0.2.0
Release:        1%{?dist}
Summary:        Additional GNOME Online Accounts setup for Microsoft 365 and Proton
License:        LicenseRef-Unspecified
Requires:       gnome-online-accounts >= 3.58
Requires:       gnome-online-accounts < 3.59
Requires:       gnome-control-center
Requires:       gvfs-goa
Requires:       evolution-ews-core
Requires:       evolution-data-server
Suggests:       proton-drive-linux
%global debug_package %{nil}

%description
An external GIO module and an account setup application for GNOME.
Microsoft 365 uses an authorized desktop registration in Microsoft Entra.
Proton accounts use local IMAP/SMTP, CalDAV and CardDAV bridges.
File integration requires the Proton Drive for Linux client.

%install
install -Dm755 %{geoa_stage}%{_libexecdir}/%{name} %{buildroot}%{_libexecdir}/%{name}
install -Dm755 %{geoa_stage}%{_libdir}/gio/modules/libgeoa.so %{buildroot}%{_libdir}/gio/modules/libgeoa.so
install -Dm644 %{geoa_stage}%{_datadir}/applications/org.luminusos.ExtendedOnlineAccounts.desktop %{buildroot}%{_datadir}/applications/org.luminusos.ExtendedOnlineAccounts.desktop

%files
%{_libexecdir}/%{name}
%{_libdir}/gio/modules/libgeoa.so
%{_datadir}/applications/org.luminusos.ExtendedOnlineAccounts.desktop

%changelog
* Thu Dec 31 2026 GNOME Extended Online Accounts - 0.2.0-1
- Group mail, calendars, contacts and files under a single Proton account.

* Thu Dec 31 2026 GNOME Extended Online Accounts - 0.1.0-1
- Package the GIO provider and the account setup application.
