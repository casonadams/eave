#!/usr/bin/env bash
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
wrapper="$script_dir/_eave"
[[ -f $wrapper ]] || { echo "Missing Zsh autoload wrapper: $wrapper" >&2; exit 1; }

work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
export SOURCE_DATE_EPOCH=0

for mapping in x86_64:amd64 aarch64:arm64; do
  target=${mapping%%:*}-unknown-linux-gnu
  arch=${mapping##*:}
  name="eave-$version-$target"
  archive="$archive_dir/$name.tar.gz"
  [[ -f $archive ]] || { echo "Missing release archive: $archive" >&2; exit 1; }

  source_dir="$work/source-$arch"
  package_dir="$work/package-$arch"
  mkdir -p -- "$source_dir" "$package_dir/DEBIAN"
  tar -xzf "$archive" -C "$source_dir" -- \
    "$name/eave" "$name/man/man1/eave.1" "$name/eave.plugin.zsh" "$name/LICENSE"
  for member in eave man/man1/eave.1 eave.plugin.zsh LICENSE; do
    path="$source_dir/$name/$member"
    [[ -f $path && ! -L $path ]] || { echo "Missing regular archive member: $name/$member" >&2; exit 1; }
  done

  install -Dm755 "$source_dir/$name/eave" "$package_dir/usr/bin/eave"
  install -Dm644 "$source_dir/$name/eave.plugin.zsh" "$package_dir/usr/share/eave/eave.plugin.zsh"
  install -Dm644 "$wrapper" "$package_dir/usr/share/zsh/site-functions/_eave"
  install -Dm644 "$source_dir/$name/LICENSE" "$package_dir/usr/share/doc/eave/copyright"
  mkdir -p "$package_dir/usr/share/man/man1"
  gzip -n -9 < "$source_dir/$name/man/man1/eave.1" > "$package_dir/usr/share/man/man1/eave.1.gz"
  chmod 644 "$package_dir/usr/share/man/man1/eave.1.gz"
  installed_size=$(du -sk "$package_dir/usr" | cut -f1)
  cat > "$package_dir/DEBIAN/control" <<EOF
Package: eave
Version: $version
Architecture: $arch
Maintainer: Cason Adams
Installed-Size: $installed_size
Depends: git, libc6 (>= 2.39), libgcc-s1 (>= 3.0)
Section: utils
Priority: optional
Homepage: https://github.com/casonadams/eave
Description: Git-backed dotfile manager compatible with yadm
 Eave is a Git-backed dotfile manager compatible with yadm repositories.
EOF
  find "$package_dir" -exec touch -h -d "@$SOURCE_DATE_EPOCH" {} +
  dpkg-deb --root-owner-group --build "$package_dir" "$work/eave_${version}_${arch}.deb"
done

mkdir -p -- "$output_dir"
for arch in amd64 arm64; do
  cp -- "$work/eave_${version}_${arch}.deb" "$output_dir/"
done
