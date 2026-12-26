Name:           slactlib
Version:        0.2.1
Release:        1%{?dist}
Summary:        Local LACT profile wizard and process watcher
URL:            https://github.com/SlyQFS/slactlib
# The project owner has not declared a license.
License:        Unspecified
Source0:        slactlib-%{version}.tar.gz
BuildRequires:  gcc
BuildRequires:  glibc-devel
BuildRequires:  make
%global debug_package %{nil}

%description
Local wizard and watcher for selecting LACT profiles.

%prep
%setup -q

%build
cargo build --locked --release --jobs 2
CARGO_TARGET_DIR=target cargo build --locked --release --no-default-features --bin slactlib-watch --jobs 2

%check
cargo test --locked --jobs 2

%install
bash packaging/containers/install.sh "$PWD" "%{buildroot}"

%files
/usr/bin/slactlib
/usr/bin/slactlib-watch
/usr/lib/systemd/user/slactlib.service
%doc /usr/share/doc/slactlib
