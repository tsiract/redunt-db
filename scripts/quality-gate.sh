#!/usr/bin/env bash
#
# ReduntDB deterministic quality gate.
#
# This is the single source of truth for the checks that must pass both locally
# (`make check`) and in GitHub PR CI — `.github/workflows/ci.yml` runs exactly
# `make check`, which runs this script, so local and CI results cannot drift.
#
# It is deliberately DETERMINISTIC: a pinned toolchain, a locked dependency
# graph, source-only static analysis, and a version-pinned duplicate-code
# detector (no mutable remote advisory feeds, no network-dependent results).
#
# Stages (all warnings are hard errors):
#   1. determinism — active rustc matches rust-toolchain.toml; Cargo.lock present & in sync
#   2. format      — `cargo fmt --check` (canonical, deterministic formatting)
#   3. lint        — clippy over all targets & features, `-D warnings`
#   4. docs        — rustdoc over the workspace, `-D warnings` (broken links fail)
#   5. build       — full workspace build, all features
#   6. test        — full test suite (unit + integration + doc tests), all features
#   7. duplicates  — jscpd copy/paste detection under a duplication threshold
#
# Any failing stage aborts the gate with a non-zero exit code.

set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

section() { printf '\n==> %s\n' "$1"; }

# 1. determinism -------------------------------------------------------------
section "determinism: pinned toolchain"
pinned="$(sed -n 's/^[[:space:]]*channel[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' rust-toolchain.toml | head -n1)"
active="$(rustc --version | awk '{print $2}')"
if [ -z "${pinned}" ]; then
  echo "cannot read 'channel' from rust-toolchain.toml" >&2
  exit 1
fi
if [ "${active}" != "${pinned}" ]; then
  echo "active rustc ${active} != pinned channel ${pinned} (rust-toolchain.toml)" >&2
  exit 1
fi
echo "rustc ${active} matches pinned channel ${pinned}"

section "determinism: locked dependency graph"
if [ ! -f Cargo.lock ]; then
  echo "Cargo.lock is missing; the dependency graph must be committed and locked" >&2
  exit 1
fi
# Fails if Cargo.lock is out of date with Cargo.toml (i.e. would change on build).
cargo metadata --locked --format-version 1 >/dev/null
echo "Cargo.lock present and in sync"

# 2. format ------------------------------------------------------------------
section "format: cargo fmt --check"
cargo fmt --all -- --check

# 3. lint --------------------------------------------------------------------
section "lint: cargo clippy (-D warnings)"
cargo clippy --all-targets --all-features --locked -- -D warnings

# 4. docs --------------------------------------------------------------------
section "docs: cargo doc (-D warnings)"
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --all-features --locked

# 5. build -------------------------------------------------------------------
section "build: cargo build --workspace"
cargo build --workspace --all-features --locked

# 6. test --------------------------------------------------------------------
section "test: cargo test --all-features"
cargo test --all-features --locked

# 7. duplicates --------------------------------------------------------------
section "duplicates: jscpd (threshold from .jscpd.json)"
if command -v jscpd >/dev/null 2>&1; then
  jscpd_cmd=(jscpd)
elif command -v npx >/dev/null 2>&1; then
  # Version-pinned so the gate is reproducible on any machine with Node.
  jscpd_cmd=(npx --yes jscpd@4.3.0)
else
  echo "duplicate detection needs 'jscpd' on PATH or 'npx' (Node.js); install with:" >&2
  echo "  npm install -g jscpd@4.3.0" >&2
  exit 1
fi
# jscpd reads .jscpd.json (path/format/threshold/ignore) and exits non-zero when
# the duplication percentage exceeds the configured threshold.
"${jscpd_cmd[@]}"

section "quality gate passed"
