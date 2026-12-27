#!/usr/bin/env bash
# Pack the binaries of one target as two release tarballs, each with a checksum file: workpot, and
# the git commands of scripts/git-commands.txt with their man pages.
# Usage: package-release.sh <version> <target> <build-dir> <output-dir>
set -euo pipefail

if [[ $# -ne 4 ]]; then
  echo "usage: $0 <version> <target> <build-dir> <output-dir>" >&2
  exit 2
fi
version="$1" target="$2" build="$3" out="$4"
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
commands="$(cat "$root/scripts/git-commands.txt")"
[[ -n "$commands" ]] || { echo "scripts/git-commands.txt lists no command" >&2; exit 1; }

staging="$(mktemp -d)"
trap 'rm -rf "$staging"' EXIT
mkdir -p "$staging/workpot" "$staging/workpot-git/bin" "$staging/workpot-git/man/man1" "$out"
out="$(cd "$out" && pwd)"

# pack <name> <file>...: the files of $staging/<name>, and the license.
pack() {
  local name="$1" archive="$1-${version}-${target}.tar.gz"
  shift
  install -m 644 "$root/LICENSE" "$staging/$name/LICENSE"
  # COPYFILE_DISABLE: no `._*` files in archives made on macOS.
  COPYFILE_DISABLE=1 tar -C "$staging/$name" -czf "$out/$archive" LICENSE "$@"
  (cd "$out" && shasum -a 256 "$archive" > "$archive.sha256")
  echo "packed $archive"
}

install -m 755 "$build/workpot" "$staging/workpot/workpot"
pack workpot workpot

files=()
for command in $commands; do
  install -m 755 "$build/$command" "$staging/workpot-git/bin/$command"
  install -m 644 "$root/crates/workpot-git-cli/man/$command.1" "$staging/workpot-git/man/man1/$command.1"
  files+=("bin/$command" "man/man1/$command.1")
done
pack workpot-git "${files[@]}"
