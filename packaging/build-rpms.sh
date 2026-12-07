#!/usr/bin/env bash
set +x
set -euo pipefail

if (( $# != 3 )); then
  echo "Usage: $0 vVERSION ARCHIVE_DIR OUTPUT_DIR" >&2
  exit 1
fi

tag=$1
if [[ ! $tag =~ ^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]]; then
  echo "Expected a stable version tag: $tag" >&2
  exit 1
fi
version=${tag#v}
archive_dir=$2
output_dir=$3
script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
# shellcheck source=packaging/rpm-signing.sh
source "$script_dir/rpm-signing.sh"

for arch in x86_64 aarch64; do
  archive="$archive_dir/eave-$version-$arch-unknown-linux-gnu.tar.gz"
  [[ -f $archive ]] || { echo "Missing release archive: $archive" >&2; exit 1; }
done

work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
rpm_signing_init "$work"
mkdir -p "$work/build"

for arch in x86_64 aarch64; do
  name="eave-$version-$arch-unknown-linux-gnu"
  archive="$archive_dir/$name.tar.gz"
  source_dir="$work/source-$arch"
  mkdir -p "$source_dir"
  python3 - "$archive" "$source_dir" "$name" <<'PY'
import os, shutil, sys, tarfile
archive, dest, prefix = sys.argv[1:]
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
  rpmsign --define "__gpg $(command -v gpg)" --define "_gpg_name $rpm_fingerprint" \
    --define "_gpg_path $GNUPGHOME" --addsign "$rpm_file"
  rpm_verify "$rpm_file"
done

mkdir -p -- "$output_dir"
for arch in x86_64 aarch64; do
  cp -- "$work/build/RPMS/$arch/eave-$version-1.$arch.rpm" "$output_dir/"
done
