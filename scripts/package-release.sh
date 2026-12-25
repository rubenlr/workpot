#!/usr/bin/env bash
# Pack the CLI binary of one target as a release tarball with a checksum file.
# Usage: package-release.sh <version> <target> <binary> <output-dir>
set -euo pipefail

if [[ $# -ne 4 ]]; then
  echo "usage: $0 <version> <target> <binary> <output-dir>" >&2
  exit 2
fi
version="$1" target="$2" binary="$3" out="$4"
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
archive="workpot-${version}-${target}.tar.gz"

staging="$(mktemp -d)"
trap 'rm -rf "$staging"' EXIT
install -m 755 "$binary" "$staging/workpot"
install -m 644 "$root/LICENSE" "$staging/LICENSE"

mkdir -p "$out"
cd "$out"
# COPYFILE_DISABLE: no `._*` files in archives made on macOS.
COPYFILE_DISABLE=1 tar -C "$staging" -czf "$archive" workpot LICENSE
shasum -a 256 "$archive" > "$archive.sha256"
echo "packed $archive"
