#!/usr/bin/env bash
set +x
set -euo pipefail

if (( $# != 1 )); then
  echo "Usage: bash packaging/rpm-repository.sh OUTPUT" >&2
  exit 2
fi
: "${GH_TOKEN:?GH_TOKEN is required}"

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source=packaging/rpm-signing.sh
source "$script_dir/rpm-signing.sh"
output=$1
mkdir -p -- "$output"
output=$(cd -- "$output" && pwd)
[[ -z $(ls -A -- "$output") ]] || { echo "Output directory must be empty: $output" >&2; exit 1; }

work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
mkdir -p "$work/download" "$work/repository"
rpm_signing_init "$work"

gh api --paginate --slurp 'repos/casonadams/eave/releases?per_page=100' > "$work/releases.json"
tag=$(python3 - "$work/releases.json" <<'PY'
import json, re, sys

with open(sys.argv[1], encoding='utf-8') as f:
    releases = [release for page in json.load(f) for release in page]
def eligible(release):
    tag = release['tag_name']
    if (release['draft'] or release['prerelease'] or not release['published_at']
            or not re.fullmatch(r'v(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)', tag)):
        return False
    required = {'SHA256SUMS', *(f'eave-{tag[1:]}-1.{arch}.rpm' for arch in ('x86_64', 'aarch64'))}
    uploaded = {a['name'] for a in release['assets'] if a['state'] == 'uploaded'}
    return required <= uploaded
releases = [r for r in releases if eligible(r)]
if not releases:
    sys.exit('No stable published release with SHA256SUMS and both RPM packages')
release = max(releases, key=lambda r: r['published_at'])
print(release['tag_name'])
PY
)
version=${tag#v}
gh release download "$tag" --repo casonadams/eave --pattern SHA256SUMS --dir "$work/download"

for arch in x86_64 aarch64; do
  name="eave-${version}-1.${arch}.rpm"
  gh release download "$tag" --repo casonadams/eave --pattern "$name" --dir "$work/repository"
  package="$work/repository/$name"
  python3 - "$work/download/SHA256SUMS" "$package" <<'PY'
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
  rpm_verify "$package"
  metadata=$(rpm -qp --dbpath "$rpm_database" --queryformat '%{NAME} %{VERSION} %{RELEASE} %{ARCH}' "$package")
  [[ $metadata == "eave $version 1 $arch" ]] || {
    echo "Unexpected RPM metadata for $name: $metadata" >&2; exit 1;
  }
done
createrepo_c "$work/repository"
gpg --batch --yes --pinentry-mode loopback --passphrase '' --local-user "$rpm_fingerprint" \
  --armor --detach-sign --output "$work/repository/repodata/repomd.xml.asc" "$work/repository/repodata/repomd.xml"
gpg --homedir "$work/verify" --batch --verify "$work/repository/repodata/repomd.xml.asc" "$work/repository/repodata/repomd.xml"
cp -a "$work/repository/." "$output/"
