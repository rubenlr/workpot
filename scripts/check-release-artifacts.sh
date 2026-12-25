#!/usr/bin/env bash
# Check that a directory holds exactly the files of one release: a tarball with the CLI and a
# matching checksum file for each target.
# Usage: check-release-artifacts.sh <version> <directory>
set -euo pipefail

TARGETS=(aarch64-apple-darwin x86_64-unknown-linux-gnu)

if [[ $# -ne 2 ]]; then
  echo "usage: $0 <version> <directory>" >&2
  exit 2
fi
version="$1"
cd "$2"

fail() {
  echo "release artifacts: $1" >&2
  exit 1
}

expected="$(for target in "${TARGETS[@]}"; do
  printf '%s\n' "workpot-${version}-${target}.tar.gz" "workpot-${version}-${target}.tar.gz.sha256"
done | LC_ALL=C sort)"
found="$(find . -mindepth 1 | sed 's|^\./||' | LC_ALL=C sort)"
[[ "$found" == "$expected" ]] || fail "expected
${expected}
but found
${found}"

for target in "${TARGETS[@]}"; do
  archive="workpot-${version}-${target}.tar.gz"
  # The file must name its own archive, or the check below would test another one.
  [[ "$(cat "$archive.sha256")" =~ ^[0-9a-f]{64}\ [\ *]([^[:space:]]+)$ ]] ||
    fail "$archive.sha256 is not a single SHA-256 line"
  [[ "${BASH_REMATCH[1]}" == "$archive" ]] ||
    fail "$archive.sha256 is the checksum of ${BASH_REMATCH[1]}"
  shasum -a 256 -c "$archive.sha256" >/dev/null || fail "$archive does not match its checksum"
  [[ "$(tar -tzf "$archive" | LC_ALL=C sort | tr '\n' ' ')" == "LICENSE workpot " ]] ||
    fail "$archive must contain LICENSE and workpot only"
done
echo "release artifacts: OK (${version})"
