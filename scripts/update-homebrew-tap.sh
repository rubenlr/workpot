#!/usr/bin/env bash
# Write the formula and README of one release into a checkout of the Homebrew tap, remove the
# old cask, and commit. Does not push. Running it again for the same release changes nothing,
# and so does running it for an older one than the tap has.
# Usage: update-homebrew-tap.sh <version> <artifact-dir> <tap-checkout>
set -euo pipefail

if [[ $# -ne 3 ]]; then
  echo "usage: $0 <version> <artifact-dir> <tap-checkout>" >&2
  exit 2
fi
version="$1" artifacts="$2" tap="$3"
scripts="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
files="$scripts/../docs/homebrew-tap-files"

# Also keeps characters out of the version that sed or Ruby would interpret.
if [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$ ]]; then
  echo "not a version: $version" >&2
  exit 1
fi
bash "$scripts/check-release-artifacts.sh" "$version" "$artifacts"

# Repairing the files of an old release must not take the tap back to it. Compared without the
# prerelease part, because `sort -V` puts 1.0.0-rc1 after 1.0.0; the second test covers that.
if [[ -f "$tap/Formula/workpot.rb" ]]; then
  current="$(sed -n 's|.*/releases/download/v\([^/]*\)/.*|\1|p' "$tap/Formula/workpot.rb" | head -1)"
  final="${version%%-*}"
  newest="$(printf '%s\n' "${current%%-*}" "$final" | sort -V | tail -1)"
  if [[ "$newest" != "$final" || ("$current" == "$final" && "$version" != "$final") ]]; then
    echo "the tap has v${current}, which is newer than v${version}; leaving it as it is"
    exit 0
  fi
fi

formula="$(sed "s/@VERSION@/${version}/g" "$files/Formula/workpot.rb")"
for checksum in "$artifacts"/*.sha256; do
  target="$(basename "$checksum" .tar.gz.sha256)"
  target="${target#"workpot-${version}-"}"
  placeholder="@SHA256:${target}@"
  if [[ "$formula" != *"$placeholder"* ]]; then
    echo "the formula template has no $placeholder" >&2
    exit 1
  fi
  formula="${formula//"$placeholder"/$(cut -d' ' -f1 "$checksum")}"
done
if grep -n '@[A-Z]' <<<"$formula" >&2; then
  echo "placeholders left in the formula" >&2
  exit 1
fi

mkdir -p "$tap/Formula"
printf '%s\n' "$formula" > "$tap/Formula/workpot.rb"
cp "$files/README.md" "$tap/README.md"
git -C "$tap" rm -q --ignore-unmatch Casks/workpot.rb
git -C "$tap" add Formula/workpot.rb README.md
if git -C "$tap" diff --cached --quiet; then
  echo "the tap already has v${version}"
  exit 0
fi
git -C "$tap" commit -q -m "chore: bump workpot to v${version}"
echo "committed v${version} to the tap"
