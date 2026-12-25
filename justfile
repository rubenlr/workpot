# Quiet by default — stdout suppressed where safe; stderr always shows errors.
set quiet
cargo := "cargo -q"

# Once per clone: pinned tools (mise.toml) and git hooks (lefthook.yml).
setup:
    mise install
    mise exec -- lefthook install

# Local dev (fast, may auto-fix)
clean:
    {{cargo}} clean

# Release build of the `workpot` binary (CLI and service).
# Traces: RUST_LOG=workpot_core=debug,workpot_service=debug,workpot_cli=debug
build:
    {{cargo}} fetch
    {{cargo}} build --release -p workpot-cli

install: build
    {{cargo}} install --path crates/workpot-cli -q

# Rewrite formatting (run before clippy / tests)
fmt-fix:
    {{cargo}} fmt --all
    {{cargo}} fix --workspace --allow-dirty --allow-staged --all-targets

# Strict fmt — CI parity; run after fmt if you want to verify
fmt-check:
    {{cargo}} fmt --all -- --check
    {{cargo}} clippy --workspace --all-targets -- -D warnings

# All tests of all crates. CI runs the same on Linux only, so run it on a Mac before a push.
test:
    {{cargo}} fetch
    {{cargo}} test --workspace --all-targets -q

alias try := test

fix: fmt-fix

alias fmt := fmt-fix

coverage:
    {{cargo}} llvm-cov test -q --workspace --all-targets --lcov --output-path lcov-rust.info

# Before a push: release build + fmt/clippy (CI `code-quality` on Ubuntu). Tests: `just test`.
pre: build fix fmt-check
    ./target/release/workpot --version

alias precommit := pre

# Sync version from repo-root version file into all manifests and Cargo.lock
version:
    bash scripts/sync-version.sh >/dev/null

# Verify manifests match version file (no writes)
version-check:
    bash scripts/sync-version.sh --check >/dev/null

# Delete local SQLite DB + WAL/SHM (stop the service first if it is locked).
db-reset:
    {{cargo}} run -p workpot-cli -- db reset
