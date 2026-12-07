#!/usr/bin/env bash
set +x
set -euo pipefail

if (( $# < 1 || $# > 2 )); then
  echo "Usage: bash packaging/rpm-repository.sh OUTPUT [TAG]" >&2
  exit 2
fi
: "${GH_TOKEN:?GH_TOKEN is required}"
: "${EAVE_RPM_SIGNING_KEY:?EAVE_RPM_SIGNING_KEY is required}"

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
public_key="$script_dir/../www/rpm/RPM-GPG-KEY-eave"
[[ -f $public_key ]] || { echo "Missing pinned public key: $public_key" >&2; exit 1; }
output=$1
mkdir -p -- "$output"
output=$(cd -- "$output" && pwd)
[[ -z $(ls -A -- "$output") ]] || { echo "Output directory must be empty: $output" >&2; exit 1; }

work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
mkdir -m 700 "$work/signing" "$work/verify"
mkdir -p "$work/download" "$work/build" "$work/rpmdb" "$work/repository"
export GNUPGHOME="$work/signing"
# Never print the secret, including on import failure.
printf '%s\n' "$EAVE_RPM_SIGNING_KEY" | gpg --batch --quiet --import 2>/dev/null || {
  echo 'Could not import RPM signing key' >&2; exit 1;
}
unset EAVE_RPM_SIGNING_KEY

gpg --homedir "$work/verify" --batch --quiet --import "$public_key" 2>/dev/null
# The checked-in file must contain exactly one primary public key, matching the
# single private primary key supplied by the release environment.
public_fingerprints=$(gpg --homedir "$work/verify" --batch --with-colons --list-keys 2>/dev/null | awk -F: '$1 == "pub" { primary=1; next } primary && $1 == "fpr" { print $10; primary=0 }')
secret_fingerprints=$(gpg --batch --with-colons --list-secret-keys 2>/dev/null | awk -F: '$1 == "sec" { primary=1; next } primary && $1 == "fpr" { print $10; primary=0 }')
[[ $public_fingerprints =~ ^[0-9A-F]{40}$ && $secret_fingerprints == "$public_fingerprints" ]] || {
  echo 'Signing key does not match the single pinned public key' >&2; exit 1;
}
fingerprint=$public_fingerprints

# GitHub's releases API is paginated; select by publication time, not tag order.
gh api --paginate --slurp 'repos/casonadams/eave/releases?per_page=100' > "$work/releases.json"
python3 - "$work/releases.json" "${2-}" > "$work/selection" <<'PY'
import json, re, sys

with open(sys.argv[1], encoding='utf-8') as f:
    releases = [release for page in json.load(f) for release in page]
requested = sys.argv[2]
def eligible(r):
    return (not r['draft'] and not r['prerelease']
            and re.fullmatch(r'v(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)', r['tag_name'])
            and any(a['name'] == 'SHA256SUMS' and a['state'] == 'uploaded' for a in r['assets']))
releases = [r for r in releases if eligible(r) and (not requested or r['tag_name'] == requested)]
if not releases:
    sys.exit('No matching stable published release with SHA256SUMS')
r = max(releases, key=lambda r: r['published_at'])
print(r['tag_name'])
for a in r['assets']:
    if a['state'] == 'uploaded':
        print(a['name'])
PY
mapfile -t selection < "$work/selection"
tag=${selection[0]}
version=${tag#v}
gh release download "$tag" --repo casonadams/eave --pattern SHA256SUMS --dir "$work/download"

for arch in x86_64 aarch64; do
  archive="eave-${version}-${arch}-unknown-linux-gnu.tar.gz"
  if ! printf '%s\n' "${selection[@]:1}" | grep -Fxq -- "$archive"; then
    continue
  fi
  gh release download "$tag" --repo casonadams/eave --pattern "$archive" --dir "$work/download"
  source_dir="$work/source-$arch"
  mkdir -p "$source_dir"
  # Match exactly one checksum entry and verify before reading the archive.
  python3 - "$work/download/SHA256SUMS" "$work/download/$archive" "$source_dir" "eave-${version}-${arch}-unknown-linux-gnu" <<'PY'
import hashlib, os, re, shutil, sys, tarfile
checksums, archive, dest, prefix = sys.argv[1:]
name = os.path.basename(archive)
with open(checksums, encoding='utf-8') as f:
    matches = [m.group(1).lower() for line in f
               if (m := re.fullmatch(r'([0-9a-fA-F]{64}) [ *](.+)\n?', line)) and m.group(2) == name]
if len(matches) != 1:
    sys.exit(f'Expected exactly one SHA256SUMS entry for {name}')
h = hashlib.sha256()
with open(archive, 'rb') as f:
    for chunk in iter(lambda: f.read(1024 * 1024), b''):
        h.update(chunk)
if h.hexdigest() != matches[0]:
    sys.exit(f'SHA256 mismatch for {name}')
files = {'eave': 'eave', 'eave.plugin.zsh': 'eave.plugin.zsh',
         'LICENSE': 'LICENSE', 'man/man1/eave.1': 'eave.1'}
with tarfile.open(archive, 'r:gz') as tar:
    for source, target in files.items():
        members = [m for m in tar.getmembers() if m.name == f'{prefix}/{source}']
        if len(members) != 1 or not members[0].isfile():
            sys.exit(f'Missing or invalid archive member: {source}')
        with tar.extractfile(members[0]) as src, open(os.path.join(dest, target), 'wb') as dst:
            shutil.copyfileobj(src, dst)
PY
  rpmbuild -bb "$script_dir/eave.spec" --target "$arch" \
    --define "_topdir $work/build" --define "eave_version $version" \
    --define "dist %{nil}" --define "eave_source $source_dir" --define "eave_packaging $script_dir"
  rpm_file="$work/build/RPMS/$arch/eave-$version-1.$arch.rpm"
  [[ -f $rpm_file ]] || { echo "Missing built RPM for $arch" >&2; exit 1; }
  # _gpg_name is supported by RPM 4 and maps to _openpgp_sign_id in RPM 6.
  rpmsign --define "_gpg_name $fingerprint" --define "_gpg_path $GNUPGHOME" --addsign "$rpm_file"
  cp -- "$rpm_file" "$work/repository/"
done

shopt -s nullglob
rpms=("$work/repository/"*.rpm)
(( ${#rpms[@]} > 0 )) || { echo 'Release contains no native Linux archives' >&2; exit 1; }
rpm --dbpath "$work/rpmdb" --initdb
rpmkeys --dbpath "$work/rpmdb" --import "$public_key"
for package in "${rpms[@]}"; do
  verification=$(rpmkeys --dbpath "$work/rpmdb" --checksig --verbose "$package") || {
    echo "RPM signature verification failed: $package" >&2; exit 1;
  }
  if [[ ! $verification =~ (Signature|signature).*OK || $verification =~ (NOKEY|NOTTRUSTED|NOTFOUND|BAD) ]]; then
    echo "RPM is not signed by the pinned key: $package" >&2; exit 1
  fi
done
createrepo_c "$work/repository"
gpg --batch --yes --pinentry-mode loopback --passphrase '' --local-user "$fingerprint" \
  --armor --detach-sign --output "$work/repository/repodata/repomd.xml.asc" "$work/repository/repodata/repomd.xml"
gpg --homedir "$work/verify" --batch --verify "$work/repository/repodata/repomd.xml.asc" "$work/repository/repodata/repomd.xml"
cp -a "$work/repository/." "$output/"
