Name:           eave
Version:        %{eave_version}
Release:        1%{?dist}
Summary:        Git-backed dotfile manager compatible with yadm
License:        MIT
URL:            https://github.com/casonadams/eave
Requires:       git
Requires:       glibc >= 2.39
Requires:       libgcc

# The release binary is already built and must not be stripped by the build host.
%global debug_package %{nil}
%global __os_install_post %{nil}

%description
Eave is a Git-backed dotfile manager compatible with yadm repositories.

%prep

%build

%install
install -Dm755 %{eave_source}/eave %{buildroot}%{_bindir}/eave
install -Dm644 %{eave_source}/eave.1 %{buildroot}%{_mandir}/man1/eave.1
install -Dm644 %{eave_source}/eave.plugin.zsh %{buildroot}%{_datadir}/eave/eave.plugin.zsh
install -Dm644 %{eave_packaging}/_eave %{buildroot}%{_datadir}/zsh/site-functions/_eave
install -Dm644 %{eave_source}/LICENSE %{buildroot}%{_datadir}/licenses/eave/LICENSE

%files
%{_bindir}/eave
%{_mandir}/man1/eave.1*
%dir %{_datadir}/eave
%{_datadir}/eave/eave.plugin.zsh
%{_datadir}/zsh/site-functions/_eave
%license %{_datadir}/licenses/eave/LICENSE
