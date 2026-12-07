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
mkdir -p "$work/download" "$work/repository/pool/main/e/eave"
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

# Select the newest published stable release with all three uploaded assets.
gh api --paginate --slurp 'repos/casonadams/eave/releases?per_page=100' > "$work/releases.json"
python3 - "$work/releases.json" > "$work/tag" <<'PY'
import json, re, sys

with open(sys.argv[1], encoding='utf-8') as f:
    releases = [release for page in json.load(f) for release in page]
def eligible(r):
    tag = r['tag_name']
    if (r['draft'] or r['prerelease'] or not r['published_at']
            or not re.fullmatch(r'v(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)', tag)):
        return False
    names = {a['name'] for a in r['assets'] if a['state'] == 'uploaded'}
    version = tag[1:]
    return {'SHA256SUMS', f'eave_{version}_amd64.deb', f'eave_{version}_arm64.deb'} <= names
releases = [r for r in releases if eligible(r)]
if not releases:
    sys.exit('No stable published release with SHA256SUMS and both Debian packages')
print(max(releases, key=lambda r: r['published_at'])['tag_name'])
PY
read -r tag < "$work/tag"
version=${tag#v}
gh release download "$tag" --repo casonadams/eave --pattern SHA256SUMS --dir "$work/download"
for arch in amd64 arm64; do
  name="eave_${version}_${arch}.deb"
  gh release download "$tag" --repo casonadams/eave --pattern "$name" --dir "$work/download"
  python3 - "$work/download/SHA256SUMS" "$work/download/$name" <<'PY'
import hashlib, os, re, sys
checksums, package = sys.argv[1:]
name = os.path.basename(package)
with open(checksums, encoding='utf-8') as f:
    matches = [m.group(1).lower() for line in f
               if (m := re.fullmatch(r'([0-9a-fA-F]{64}) [ *](.+)\n?', line)) and m.group(2) == name]
if len(matches) != 1:
    sys.exit(f'Expected exactly one SHA256SUMS entry for {name}')
h = hashlib.sha256()
with open(package, 'rb') as f:
    for chunk in iter(lambda: f.read(1024 * 1024), b''):
        h.update(chunk)
if h.hexdigest() != matches[0]:
    sys.exit(f'SHA256 mismatch for {name}')
PY
  package="$work/download/$name"
  [[ $(dpkg-deb -f "$package" Package) == eave && $(dpkg-deb -f "$package" Version) == "$version" && $(dpkg-deb -f "$package" Architecture) == "$arch" ]] || {
    echo "Invalid package metadata: $name" >&2; exit 1;
  }
  cp -- "$package" "$work/repository/pool/main/e/eave/$name"
done

cd -- "$work/repository"
for arch in amd64 arm64; do
  index="dists/stable/main/binary-$arch"
  mkdir -p -- "$index"
  dpkg-scanpackages --arch "$arch" pool /dev/null > "$index/Packages"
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
