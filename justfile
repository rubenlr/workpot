# Quiet by default — stdout suppressed where safe; stderr always shows errors.
set quiet
cargo := "cargo -q"
pnpm := "pnpm --reporter=silent"

# Local dev (fast, may auto-fix)
clean:
    {{cargo}} clean
    {{pnpm}} run clean

# CLI release + tray bundle (macOS)
build:
    {{cargo}} fetch
    {{cargo}} build --release -p workpot-cli
    {{pnpm}} install --frozen-lockfile
    CI=true {{pnpm}} run tauri:build

install: build
    {{cargo}} install --path crates/workpot-cli -q

# Tray dev only (no release DMG — use `just build` for bundles).
# macOS only — requires Tauri tray + webview (v1 has no Linux/Windows tray).
# Git refresh loading is tray-icon only (no panel spinner).
# Trace tray: RUST_LOG=workpot_tray_lib=debug,workpot_core=debug just launch
# Sync push/pull traces: RUST_LOG=workpot_tray_lib=info just launch
# Trace CLI: RUST_LOG=workpot_core=debug,workpot_cli=debug workpot sync
# Webview: right-click panel → Inspect → Console ([workpot-tray] lines)
launch:
    {{cargo}} build -p workpot-tray
    RUST_LOG=workpot_tray_lib=debug,workpot_core=debug {{pnpm}} run tauri dev

sbook:
    {{pnpm}} run build:storybook
    {{pnpm}} run storybook

# CI `storybook` job — stories as Vitest browser tests (headless Chromium via Playwright)
test-storybook:
    {{pnpm}} run test:storybook:run

# Rewrite formatting (run before clippy / tests)
fmt-fix:
    {{cargo}} fmt --all
    {{cargo}} fix --workspace --allow-dirty --allow-staged --all-targets
    {{pnpm}} exec eslint --fix . --quiet
    {{pnpm}} exec prettier --write . --log-level warn

# Strict fmt — CI parity; run after fmt if you want to verify
fmt-check:
    {{cargo}} fmt --all -- --check
    {{pnpm}} exec eslint . --quiet
    {{pnpm}} exec prettier --check . --log-level warn
    {{pnpm}} exec svelte-kit sync >/dev/null
    {{pnpm}} exec svelte-check --tsconfig ./tsconfig.json --threshold error
    {{cargo}} clippy --workspace --fix --allow-dirty --allow-staged --all-targets -- -D warnings

# CI test-macos job — cargo/vitest/coverage/bundle only (`fmt-check` covers format/lint/svelte-check).
# macOS only — ends with `tauri:build` (tray bundle smoke). Linux: `cargo test` + `pnpm test` only.
# Opt-in AppKit tray regression test (puts a real icon in the menu bar briefly; macOS only)
test-gui:
    WORKPOT_GUI_TESTS=1 cargo test -p workpot-tray --test tray_menu_gui

test:
    {{cargo}} fetch
    {{pnpm}} install --frozen-lockfile
    {{cargo}} test -p workpot-core -p workpot-service -p workpot-cli -p workpot-tray --all-targets -q
    {{pnpm}} run test:coverage -- --reporter=dot
    CI=true {{pnpm}} run tauri:build

# macOS only — alias for `test` (local CI test-macos parity).
alias try := test

fix: fmt-fix

alias fmt := fmt-fix

# One-time: `just coverage-tools` (crate is cargo-llvm-cov; needs llvm-tools-preview)
coverage-tools:
    rustup component add llvm-tools-preview -q
    {{cargo}} install cargo-llvm-cov --locked -q

coverage:
    {{cargo}} llvm-cov test -q -p workpot-core -p workpot-service -p workpot-cli --all-targets --lcov --output-path lcov-core-cli.info
    {{cargo}} llvm-cov test -q -p workpot-tray --all-targets --lcov --output-path lcov-tray.info

# Pre-push: release build + fmt/clippy (CI `code-quality` on Ubuntu). Tests: `just test` (CI `test-macos` on macOS).
# macOS only — `build` includes `tauri:build`. No cargo deny/audit until Tauri 3 — see CONTRIBUTING.md.
pre: build fix fmt-check
    ./target/release/workpot --version

alias precommit := pre

# Sync version from repo-root version file into all manifests and lockfiles
version:
    bash scripts/sync-version.sh >/dev/null

# Verify manifests match version file (no writes)
version-check:
    bash scripts/sync-version.sh --check >/dev/null

# Delete local SQLite DB + WAL/SHM (quit tray first if locked).
db-reset:
    {{cargo}} run -p workpot-cli -- db reset
