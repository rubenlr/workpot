#!/usr/bin/env bash
# Sync workspace manifests from repo-root version file.
# Usage: sync-version.sh [--check]
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

CHECK_ONLY=false
if [[ "${1:-}" == "--check" ]]; then
  CHECK_ONLY=true
fi

CARGO_MANIFESTS=(
  crates/workpot-core/Cargo.toml
  crates/workpot-service/Cargo.toml
  crates/workpot-cli/Cargo.toml
  src-tauri/Cargo.toml
)
CRATES=(workpot-core workpot-service workpot-cli workpot-tray)

VERSION="$(bash scripts/read-workspace-version.sh)"
if [[ -z "$VERSION" ]]; then
  echo "version file is empty" >&2
  exit 1
fi

read_cargo_package_version() {
  awk -F ' *= *' '
    /^\[package\]$/ { in_pkg = 1; next }
    /^\[/ { in_pkg = 0 }
    in_pkg && $1 == "version" {
      gsub(/"/, "", $2)
      print $2
      exit
    }
  ' "$1"
}

read_json_version() {
  node -e "const j=JSON.parse(require('fs').readFileSync(process.argv[1],'utf8')); process.stdout.write(j.version||'')" "$1"
}

read_tauri_version() {
  node -e "const j=JSON.parse(require('fs').readFileSync(process.argv[1],'utf8')); process.stdout.write(j.version||'')" "$1"
}

# Prints "<crate> <version>" for each dependency on another workspace crate.
read_workspace_dep_versions() {
  sed -nE 's|^(workpot-[a-z]+) = \{ path = "[^"]*", version = "([^"]*)".*|\1 \2|p' "$1"
}

read_cargo_lock_version() {
  awk -v name="$1" '
    $0 == "name = \"" name "\"" { found = 1; next }
    found && $1 == "version" { gsub(/"/, "", $3); print $3; exit }
  ' Cargo.lock
}

verify_all() {
  local failed=0

  if [[ "$(bash scripts/read-workspace-version.sh)" != "$VERSION" ]]; then
    echo "version file drift" >&2
    failed=1
  fi

  for file in "${CARGO_MANIFESTS[@]}"; do
    local actual dep
    actual="$(read_cargo_package_version "$file")"
    if [[ "$actual" != "$VERSION" ]]; then
      echo "$file package.version is $actual, expected $VERSION" >&2
      failed=1
    fi
    while read -r dep actual; do
      if [[ "$actual" != "$VERSION" ]]; then
        echo "$file requires $dep $actual, expected $VERSION" >&2
        failed=1
      fi
    done < <(read_workspace_dep_versions "$file")
  done

  for file in package.json src-tauri/tauri.conf.json; do
    local actual
    actual="$(read_json_version "$file")"
    if [[ "$actual" != "$VERSION" ]]; then
      echo "$file version is $actual, expected $VERSION" >&2
      failed=1
    fi
  done

  for crate in "${CRATES[@]}"; do
    local actual
    actual="$(read_cargo_lock_version "$crate")"
    if [[ "$actual" != "$VERSION" ]]; then
      echo "Cargo.lock $crate version is $actual, expected $VERSION" >&2
      failed=1
    fi
  done

  return "$failed"
}

update_cargo_package_version() {
  local file="$1"
  awk -v ver="$VERSION" '
    /^\[package\]$/ { in_pkg = 1; print; next }
    /^\[/ { in_pkg = 0 }
    in_pkg && /^version = / { print "version = \"" ver "\""; next }
    { print }
  ' "$file" >"$file.tmp"
  mv "$file.tmp" "$file"
}

update_workspace_dep_versions() {
  local file="$1"
  sed -E "s|^(workpot-[a-z]+ = \\{ path = \"[^\"]*\", version = )\"[^\"]*\"|\\1\"${VERSION}\"|" "$file" >"$file.tmp"
  mv "$file.tmp" "$file"
}

sync_manifests() {
  for file in "${CARGO_MANIFESTS[@]}"; do
    update_cargo_package_version "$file"
    update_workspace_dep_versions "$file"
  done

  node -e "
    const fs = require('fs');
    const version = process.argv[1];
    for (const file of ['package.json', 'src-tauri/tauri.conf.json']) {
      const data = JSON.parse(fs.readFileSync(file, 'utf8'));
      data.version = version;
      fs.writeFileSync(file, JSON.stringify(data, null, 2) + '\n');
    }
  " "$VERSION"

  # Only the workspace's own versions; `cargo generate-lockfile` would upgrade every crate.
  cargo update --workspace
}

if $CHECK_ONLY; then
  if verify_all; then
    echo "version sync OK ($VERSION)"
  else
    echo "version sync drift detected; run: just version" >&2
    exit 1
  fi
else
  sync_manifests
  if verify_all; then
    echo "synced version $VERSION"
  else
    echo "sync completed but verification failed" >&2
    exit 1
  fi
fi
