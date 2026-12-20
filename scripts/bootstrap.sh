#!/usr/bin/env bash
#
# ReduntDB developer bootstrap — the implementation of `make install` (and of
# bare `make`). It is IDEMPOTENT: it detects what is missing and installs only
# that, and never touches the repository tree, so it is safe to re-run.
#
# It provisions everything a normal dev loop and the deterministic quality gate
# (`make check`) need:
#
#   * Rust         — rustup + the pinned toolchain from rust-toolchain.toml
#                    (1.92.0) with the rustfmt + clippy components the gate uses.
#   * protoc       — pinned 3.21.12. The raft-proto build runs protobuf-build
#                    0.14, which rejects protoc >= 4 (e.g. Homebrew's current
#                    37) with "PROTOC version not usable"; so a pinned 3.21.12 is
#                    placed at ~/.local/bin/protoc312 and exported as PROTOC.
#   * Node + jscpd — the duplicate-code detector `make check` runs (pinned 4.3.0).
#   * gh           — the GitHub CLI, used to open the phase pull request.
#
# Usage: scripts/bootstrap.sh      (or: make install / make)
set -euo pipefail

# Repository root (the parent of this script's directory).
repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

# Make Homebrew and the cargo bin visible for the rest of this script.
export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"

say() { printf '\n==> %s\n' "$1"; }
have() { command -v "$1" >/dev/null 2>&1; }

# 1. Rust toolchain -----------------------------------------------------------
say "Rust toolchain"
if have rustup; then
  echo "rustup already installed ($(rustup --version 2>/dev/null | head -n1))"
else
  echo "rustup not found — installing via rustup.rs (profile: minimal)..."
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
    | sh -s -- -y --profile minimal --no-modify-path
fi

pinned="$(sed -n 's/^[[:space:]]*channel[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' rust-toolchain.toml | head -n1)"
if [ -z "$pinned" ]; then
  echo "cannot read 'channel' from rust-toolchain.toml" >&2
  exit 1
fi
echo "ensuring pinned toolchain ${pinned} with rustfmt + clippy..."
rustup toolchain install "$pinned" --profile minimal -c rustfmt -c clippy

# 2. protoc (pinned) ----------------------------------------------------------
say "protoc (pinned 3.21.12 for the raft-proto build)"
protoc_pin="3.21.12"
protoc_bin="$HOME/.local/bin/protoc312"
if [ -n "${PROTOC:-}" ] && [ -x "${PROTOC}" ]; then
  echo "PROTOC already set and executable: ${PROTOC}"
elif [ -x "$protoc_bin" ]; then
  echo "found pinned protoc: $protoc_bin ($("$protoc_bin" --version))"
  export PROTOC="$protoc_bin"
else
  case "$(uname -sm)" in
    "Darwin arm64")  protoc_platform="osx-aarch_64" ;;
    "Darwin x86_64") protoc_platform="osx-x86_64" ;;
    "Linux x86_64")  protoc_platform="linux-x86_64" ;;
    "Linux aarch64") protoc_platform="linux-aarch_64" ;;
    *) echo "unsupported platform for the protoc download: $(uname -sm)" >&2; exit 1 ;;
  esac
  url="https://github.com/protocolbuffers/protobuf/releases/download/v${protoc_pin}/protoc-${protoc_pin}-${protoc_platform}.zip"
  echo "downloading protoc ${protoc_pin} (${protoc_platform})..."
  mkdir -p "$HOME/.local/bin"
  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' EXIT
  curl --proto '=https' --tlsv1.2 -fSL "$url" -o "$tmp/protoc.zip"
  unzip -o -q "$tmp/protoc.zip" -d "$tmp/extract"
  install -m 0755 "$tmp/extract/bin/protoc" "$protoc_bin"
  echo "installed $protoc_bin ($("$protoc_bin" --version))"
  export PROTOC="$protoc_bin"
fi

# 3. Node + jscpd -------------------------------------------------------------
say "jscpd (duplicate-code detector)"
if have jscpd; then
  echo "jscpd already installed: $(command -v jscpd)"
else
  if ! have npm; then
    if have brew; then
      echo "npm not found — installing Node.js via Homebrew..."
      brew install node
    else
      echo "need Node.js or Homebrew to install jscpd" >&2
      exit 1
    fi
  fi
  echo "installing jscpd@4.3.0 via npm..."
  npm install -g jscpd@4.3.0
fi

# 4. GitHub CLI ---------------------------------------------------------------
say "GitHub CLI (gh)"
if have gh; then
  echo "gh already installed: $(gh --version | head -n1)"
elif have brew; then
  echo "installing gh via Homebrew..."
  brew install gh
else
  echo "Homebrew not found; install gh manually: https://github.com/cli/cli#installation" >&2
fi

# Summary ---------------------------------------------------------------------
jscpd_state="missing"; if have jscpd; then jscpd_state="present"; fi
gh_state="missing"; if have gh; then gh_state="present"; fi

say "bootstrap complete"
cat <<EOF
Verified:
  rustup + Rust ${pinned} (rustfmt, clippy)
  PROTOC       = ${PROTOC:-<unset>}
  jscpd        = ${jscpd_state}
  gh           = ${gh_state}

The Makefile exports PATH and the pinned PROTOC for every target, so you can go
straight to:
  make check    # the deterministic quality gate
  make dev      # start the dev harness

If you call cargo directly (outside make), point it at the pinned protoc:
  export PROTOC="$HOME/.local/bin/protoc312"
EOF
