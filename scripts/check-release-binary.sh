#!/usr/bin/env bash
# Check that a release binary needs only what every supported system has. On Linux that is glibc,
# up to the version that INSTALL.md promises; the image that links the binary decides which one
# it needs. On macOS it is what the system ships, so nothing from Homebrew. Run it on the
# system that the binary is for.
# Usage: check-release-binary.sh <binary>
set -euo pipefail

MAX_GLIBC=2.39

if [[ $# -ne 1 ]]; then
  echo "usage: $0 <binary>" >&2
  exit 2
fi
binary="$1"

fail() {
  echo "$binary: $1" >&2
  exit 1
}

case "$(uname -s)" in
  Darwin)
    libraries="$(otool -L "$binary" | awk 'NR > 1 { print $1 }')"
    allowed='^(/usr/lib/|/System/Library/)'
    ;;
  Linux)
    libraries="$(objdump -p "$binary" | awk '$1 == "NEEDED" { print $2 }')"
    allowed='^(libc\.so\.6|libm\.so\.6|libgcc_s\.so\.1|ld-linux-x86-64\.so\.2)$'
    glibc="$(objdump -T "$binary" | grep -oE 'GLIBC_[0-9]+(\.[0-9]+)+' | sed 's/^GLIBC_//' | sort -Vu | tail -1)"
    echo "needs glibc ${glibc}"
    [[ "$(printf '%s\n' "$glibc" "$MAX_GLIBC" | sort -V | tail -1)" == "$MAX_GLIBC" ]] ||
      fail "needs glibc $glibc, but at most $MAX_GLIBC is allowed"
    ;;
  *) fail "cannot check binaries on $(uname -s)" ;;
esac

[[ -n "$libraries" ]] || fail "no linked libraries found"
echo "links to:"
echo "$libraries"
if unexpected="$(grep -vE "$allowed" <<<"$libraries")"; then
  fail "unexpected library: $unexpected"
fi
