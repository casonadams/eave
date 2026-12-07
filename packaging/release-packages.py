#!/usr/bin/env python3
"""Download and verify the newest complete stable release packages."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile


REPOSITORY = "casonadams/eave"
STABLE_TAG = re.compile(r"v(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)")
CHECKSUM = re.compile(r"([0-9a-fA-F]{64}) [ *](.+)")
ARCHITECTURES = {"deb": ("amd64", "arm64"), "rpm": ("x86_64", "aarch64")}


def package_name(kind, version, arch):
    if kind == "deb":
        return f"eave_{version}_{arch}.deb"
    return f"eave-{version}-1.{arch}.rpm"


def select_releases(kind):
    result = subprocess.run(
        ["gh", "api", "--paginate", "--slurp", f"repos/{REPOSITORY}/releases?per_page=100"],
        check=True, stdout=subprocess.PIPE,
    )
    releases = []
    for page in json.loads(result.stdout):
        for release in page:
            tag = release["tag_name"]
            if (release["draft"] or release["prerelease"] or not release["published_at"]
                    or not STABLE_TAG.fullmatch(tag)):
                continue
            names = {asset["name"] for asset in release["assets"] if asset["state"] == "uploaded"}
            packages = [package_name(kind, tag[1:], arch) for arch in ARCHITECTURES[kind]]
            if {"SHA256SUMS", *packages} <= names:
                releases.append(release)
    releases.sort(key=lambda release: release["published_at"], reverse=True)
    if not releases:
        raise ValueError(f"No stable published release with SHA256SUMS and both {kind} packages")
    return releases[:3]


def verify_packages(directory, names):
    expected = {}
    with (directory / "SHA256SUMS").open(encoding="utf-8", newline="") as checksums:
        for line in checksums:
            line = line.removesuffix("\n")
            match = CHECKSUM.fullmatch(line)
            if match and match.group(2) in names:
                name = match.group(2)
                if name in expected:
                    raise ValueError(f"Duplicate SHA256SUMS entry for {name}")
                expected[name] = match.group(1).lower()
            elif any(line.endswith(" " + name) or line.endswith(" *" + name) for name in names):
                raise ValueError("Invalid SHA256SUMS entry for a selected package")
    for name in names:
        if name not in expected:
            raise ValueError(f"Missing SHA256SUMS entry for {name}")
        digest = hashlib.sha256()
        with (directory / name).open("rb") as package:
            for chunk in iter(lambda: package.read(1024 * 1024), b""):
                digest.update(chunk)
        if digest.hexdigest() != expected[name]:
            raise ValueError(f"SHA256 mismatch for {name}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("kind", choices=ARCHITECTURES)
    parser.add_argument("output_dir", type=Path)
    args = parser.parse_args()
    if not args.output_dir.is_dir():
        parser.error("OUTPUT_DIR must be an existing directory")

    releases = select_releases(args.kind)
    manifest = []
    with tempfile.TemporaryDirectory(dir=args.output_dir, prefix=".release-packages-") as tmp:
        root = Path(tmp)
        for index, release in enumerate(releases):
            tag = release["tag_name"]
            version = tag[1:]
            directory = root / str(index)
            directory.mkdir()
            names = [package_name(args.kind, version, arch) for arch in ARCHITECTURES[args.kind]]
            command = ["gh", "release", "download", tag, "--repo", REPOSITORY, "--dir", str(directory)]
            for name in ["SHA256SUMS", *names]:
                command.extend(("--pattern", name))
            subprocess.run(command, check=True, stdout=sys.stderr)
            verify_packages(directory, names)
            manifest.extend((version, arch, name, directory / name)
                            for arch, name in zip(ARCHITECTURES[args.kind], names))
        for _, _, name, _ in manifest:
            if (args.output_dir / name).exists():
                raise ValueError(f"Output file already exists: {name}")
        for _, _, name, source in manifest:
            os.replace(source, args.output_dir / name)
    for version, arch, name, _ in manifest:
        print(version, arch, name)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(str(error))
