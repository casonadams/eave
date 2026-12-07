#!/usr/bin/env bash
set +x
set -euo pipefail

if (( $# != 1 )); then
  echo "Usage: $0 OUTPUT_DIR" >&2
  exit 1
fi
: "${GH_TOKEN:?GH_TOKEN is required}"
: "${EAVE_APT_SIGNING_KEY:?EAVE_APT_SIGNING_KEY is required}"

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
public_key="$script_dir/../www/apt/eave-archive-keyring.asc"
[[ -f $public_key ]] || { echo "Missing pinned public key: $public_key" >&2; exit 1; }
mkdir -p -- "$1"
output=$(cd -- "$1" && pwd)
[[ -z $(ls -A -- "$output") ]] || { echo "Output directory must be empty: $output" >&2; exit 1; }

work=$(mktemp -d)
trap 'gpgconf --homedir "$work/signing" --kill gpg-agent >/dev/null 2>&1 || :; rm -rf -- "$work"' EXIT
mkdir -m 700 "$work/signing" "$work/verify"
packages="$work/repository/pool/main/e/eave"
mkdir -p "$packages"
export GNUPGHOME="$work/signing"
printf '%s\n' "$EAVE_APT_SIGNING_KEY" | gpg --batch --quiet --import 2>/dev/null || {
  echo 'Could not import APT signing key' >&2; exit 1;
}
unset EAVE_APT_SIGNING_KEY
gpg --homedir "$work/verify" --batch --quiet --import "$public_key" 2>/dev/null || {
  echo 'Could not import pinned APT public key' >&2; exit 1;
}
public_fingerprints=$(gpg --homedir "$work/verify" --batch --with-colons --list-keys 2>/dev/null | awk -F: '$1 == "pub" { primary=1; next } primary && $1 == "fpr" { print $10; primary=0 }')
secret_fingerprints=$(gpg --batch --with-colons --list-secret-keys 2>/dev/null | awk -F: '$1 == "sec" { primary=1; next } primary && $1 == "fpr" { print $10; primary=0 }')
verify_secrets=$(gpg --homedir "$work/verify" --batch --with-colons --list-secret-keys 2>/dev/null | awk -F: '$1 == "sec" { print $1 }')
[[ $public_fingerprints =~ ^([0-9A-F]{40}|[0-9A-F]{64})$ && $secret_fingerprints == "$public_fingerprints" && -z $verify_secrets ]] || {
  echo 'Signing key does not match the single pinned public key' >&2; exit 1;
}
fingerprint=$public_fingerprints

python3 "$script_dir/release-packages.py" deb "$packages" > "$work/packages"
while read -r version arch name; do
  package="$packages/$name"
  [[ $(dpkg-deb -f "$package" Package) == eave && $(dpkg-deb -f "$package" Version) == "$version" && $(dpkg-deb -f "$package" Architecture) == "$arch" ]] || {
    echo "Invalid package metadata: $name" >&2; exit 1;
  }
done < "$work/packages"

cd -- "$work/repository"
for arch in amd64 arm64; do
  index="dists/stable/main/binary-$arch"
  mkdir -p -- "$index"
  dpkg-scanpackages --multiversion --arch "$arch" pool /dev/null > "$index/Packages"
  gzip -n -9 -c "$index/Packages" > "$index/Packages.gz"
done
apt-ftparchive \
  -o APT::FTPArchive::Release::Origin=eave \
  -o APT::FTPArchive::Release::Label=eave \
  -o APT::FTPArchive::Release::Suite=stable \
  -o APT::FTPArchive::Release::Codename=stable \
  -o 'APT::FTPArchive::Release::Architectures=amd64 arm64' \
  -o APT::FTPArchive::Release::Components=main \
  release dists/stable > "$work/Release"
mv -- "$work/Release" dists/stable/Release
gpg --batch --yes --pinentry-mode loopback --passphrase '' --local-user "$fingerprint" \
  --clearsign --output dists/stable/InRelease dists/stable/Release
gpg --batch --yes --pinentry-mode loopback --passphrase '' --local-user "$fingerprint" \
  --armor --detach-sign --output dists/stable/Release.gpg dists/stable/Release
gpg --homedir "$work/verify" --batch --verify dists/stable/InRelease
gpg --homedir "$work/verify" --batch --verify dists/stable/Release.gpg dists/stable/Release
cp -a -- . "$output/"
