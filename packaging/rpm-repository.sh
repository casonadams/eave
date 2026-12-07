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
mkdir -p "$work/repository"
rpm_signing_init "$work"

python3 "$script_dir/release-packages.py" rpm "$work/repository" > "$work/packages"
while read -r version arch name; do
  package="$work/repository/$name"
  rpm_verify "$package"
  metadata=$(rpm -qp --dbpath "$rpm_database" --queryformat '%{NAME} %{VERSION} %{RELEASE} %{ARCH}' "$package")
  [[ $metadata == "eave $version 1 $arch" ]] || {
    echo "Unexpected RPM metadata for $name: $metadata" >&2; exit 1;
  }
done < "$work/packages"
createrepo_c "$work/repository"
gpg --batch --yes --pinentry-mode loopback --passphrase '' --local-user "$rpm_fingerprint" \
  --armor --detach-sign --output "$work/repository/repodata/repomd.xml.asc" "$work/repository/repodata/repomd.xml"
gpg --homedir "$work/verify" --batch --verify "$work/repository/repodata/repomd.xml.asc" "$work/repository/repodata/repomd.xml"
cp -a "$work/repository/." "$output/"
