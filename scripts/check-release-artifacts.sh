#!/usr/bin/env bash
# Check that a directory holds exactly the files of one release: for each target a tarball with
# workpot and one with the git commands, each with a matching checksum file.
# Usage: check-release-artifacts.sh <version> <directory>
set -euo pipefail

TARGETS=(aarch64-apple-darwin x86_64-unknown-linux-gnu)
ARCHIVES=(workpot workpot-git)

if [[ $# -ne 2 ]]; then
  echo "usage: $0 <version> <directory>" >&2
  exit 2
fi
version="$1"
scripts="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
commands="$(cat "$scripts/git-commands.txt")"
cd "$2"

fail() {
  echo "release artifacts: $1" >&2
  exit 1
}

# What each tarball holds, sorted as `tar -t` is below.
contents() {
  case "$1" in
    workpot) printf '%s\n' LICENSE workpot ;;
    workpot-git)
      echo LICENSE
      for command in $commands; do
        printf '%s\n' "bin/$command" "man/man1/$command.1"
      done
      ;;
  esac | LC_ALL=C sort
}
[[ -n "$commands" ]] || fail "scripts/git-commands.txt lists no command"

expected="$(for target in "${TARGETS[@]}"; do
  for name in "${ARCHIVES[@]}"; do
    printf '%s\n' "${name}-${version}-${target}.tar.gz" "${name}-${version}-${target}.tar.gz.sha256"
  done
done | LC_ALL=C sort)"
found="$(find . -mindepth 1 | sed 's|^\./||' | LC_ALL=C sort)"
[[ "$found" == "$expected" ]] || fail "expected
${expected}
but found
${found}"

for target in "${TARGETS[@]}"; do
  for name in "${ARCHIVES[@]}"; do
    archive="${name}-${version}-${target}.tar.gz"
    # The file must name its own archive, or the check below would test another one.
    [[ "$(cat "$archive.sha256")" =~ ^[0-9a-f]{64}\ [\ *]([^[:space:]]+)$ ]] ||
      fail "$archive.sha256 is not a single SHA-256 line"
    [[ "${BASH_REMATCH[1]}" == "$archive" ]] ||
      fail "$archive.sha256 is the checksum of ${BASH_REMATCH[1]}"
    shasum -a 256 -c "$archive.sha256" >/dev/null || fail "$archive does not match its checksum"
    wanted="$(contents "$name")"
    [[ "$(tar -tzf "$archive" | LC_ALL=C sort)" == "$wanted" ]] ||
      fail "$archive must contain $(tr '\n' ' ' <<<"$wanted")and nothing else"
  done
done
echo "release artifacts: OK (${version})"
