#!/usr/bin/env bash
# Write the formulas and README of one release into a checkout of the Homebrew tap, remove the
# old cask, and commit. Does not push. Running it again for the same release changes nothing.
# Each formula is judged by itself: one that the tap has in a newer version stays as it is.
# Usage: update-homebrew-tap.sh <version> <artifact-dir> <tap-checkout>
set -euo pipefail

# A git hook or `git rebase -x` sets GIT_DIR and others, which would win over `git -C "$tap"`.
# shellcheck disable=SC2046 # one name per word
unset $(git rev-parse --local-env-vars)

FORMULAE=(workpot workpot-git)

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

# Whether the formula in the tap is of a newer release. Repairing the files of an old release must
# not take the tap back to it. Compared without the prerelease part, because `sort -V` puts
# 1.0.0-rc1 after 1.0.0; the second test covers that.
tap_is_newer() {
  local formula="$tap/Formula/$1.rb" current final newest
  [[ -f "$formula" ]] || return 1
  current="$(sed -n 's|.*/releases/download/v\([^/]*\)/.*|\1|p' "$formula" | head -1)"
  final="${version%%-*}"
  newest="$(printf '%s\n' "${current%%-*}" "$final" | sort -V | tail -1)"
  [[ "$newest" != "$final" || ("$current" == "$final" && "$version" != "$final") ]] || return 1
  echo "the tap has $1 v${current}, which is newer than v${version}; leaving it as it is"
}

# The formula of one archive, with the version and the checksums of this release.
render() {
  local archive="$1" formula checksum target placeholder
  formula="$(sed "s/@VERSION@/${version}/g" "$files/Formula/$archive.rb")"
  # `$archive-$version-` does not match the other archive: a version starts with a digit.
  for checksum in "$artifacts/$archive-${version}-"*.sha256; do
    target="$(basename "$checksum" .tar.gz.sha256)"
    target="${target#"$archive-${version}-"}"
    placeholder="@SHA256:${target}@"
    if [[ "$formula" != *"$placeholder"* ]]; then
      echo "the template of $archive has no $placeholder" >&2
      return 1
    fi
    formula="${formula//"$placeholder"/$(cut -d' ' -f1 "$checksum")}"
  done
  if grep -n '@[A-Z]' <<<"$formula" >&2; then
    echo "placeholders left in the formula $archive" >&2
    return 1
  fi
  printf '%s\n' "$formula"
}

# All of them are rendered before the first file is written.
names=() rendered=() newer=0
for name in "${FORMULAE[@]}"; do
  if tap_is_newer "$name"; then
    newer=1
    continue
  fi
  formula="$(render "$name")"
  names+=("$name")
  rendered+=("$formula")
done
if [[ ${#names[@]} -eq 0 ]]; then
  exit 0
fi

mkdir -p "$tap/Formula"
changed=()
for i in "${!names[@]}"; do
  path="Formula/${names[$i]}.rb"
  printf '%s\n' "${rendered[$i]}" > "$tap/$path"
  git -C "$tap" add "$path"
  git -C "$tap" diff --cached --quiet -- "$path" || changed+=("${names[$i]}")
done
# The README of a newer release stays.
if [[ $newer -eq 0 ]]; then
  cp "$files/README.md" "$tap/README.md"
  git -C "$tap" add README.md
  git -C "$tap" rm -q --ignore-unmatch Casks/workpot.rb
fi
if git -C "$tap" diff --cached --quiet; then
  echo "the tap already has v${version}"
  exit 0
fi
subject="chore: update the tap for v${version}"
if [[ ${#changed[@]} -gt 0 ]]; then
  list="${changed[*]}"
  subject="chore: bump ${list// / and } to v${version}"
fi
git -C "$tap" commit -q -m "$subject"
echo "committed v${version} to the tap"
