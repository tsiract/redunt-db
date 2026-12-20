# ReduntDB — Phase 0 Makefile
#
# Bare `make` (and `make install`) bootstraps the developer environment: it
# detects what is missing and installs the Rust toolchain and every other
# dependency (protoc, jscpd/Node, gh) — see scripts/bootstrap.sh.
#
# Required contract (PLAN.md §16; docs/plans/architecture/rust-architecture.md §8):
#   make dev    start the development process (MUST call `make kill` first)
#   make kill   terminate processes started by development commands (PID-scoped,
#               never pattern-matches process names, so unrelated processes are safe)
#   make check  the deterministic quality gate (the single CI gate): pinned
#               toolchain + locked dependency graph, formatting, clippy
#               (-D warnings), rustdoc (-D warnings), build, tests, and
#               duplicate-code detection. Runs scripts/quality-gate.sh so local
#               and GitHub PR CI cannot drift.
# Plus useful extras: test, bench, clean, fmt, clippy, doc, dup-check, build.
#
# The workspace now exists, so every target below runs a real command — there are
# no "nothing to do" no-op branches.

SHELL := /bin/bash
# Bare `make` bootstraps the environment rather than printing help; run
# `make help` for the target list.
.DEFAULT_GOAL := install

# Ensure the cargo bin and Homebrew are visible to every recipe, so `make`
# works from a non-login shell where ~/.cargo/bin is not yet on PATH.
export PATH := $(HOME)/.cargo/bin:/opt/homebrew/bin:$(PATH)

# The raft-proto build needs protoc 3.21.12 (protobuf-build 0.14 rejects
# protoc >= 4, e.g. Homebrew's 37). `make install` provisions it at
# ~/.local/bin/protoc312; prefer it when present, otherwise fall back to
# whatever protoc the environment already provides (as on CI runners).
PROTOC ?= $(shell test -x "$(HOME)/.local/bin/protoc312" && echo "$(HOME)/.local/bin/protoc312")
ifneq ($(PROTOC),)
export PROTOC
endif

DEV_PORT ?= 7878
DEV_DIR  ?= .redunt-dev
PID_FILE ?= .redunt-dev.pid
LOG_FILE ?= .redunt-dev.log
BIN      ?= redunt-server

# Locate cargo. GNU make's direct-exec path (used by dev/test/build/bench/fmt/
# clippy, which run `cargo …` with no shell metacharacters) resolves the program
# with the PATH make *started* with, not the PATH exported above — so `make dev`
# from a shell without ~/.cargo/bin on PATH would fail with "cargo: No such file
# or directory". Resolve cargo to an absolute path (the usual rustup location)
# when possible; recipes that go through a shell inherit the exported PATH.
CARGO ?= $(firstword $(wildcard $(HOME)/.cargo/bin/cargo /usr/local/bin/cargo) cargo)

.PHONY: help install dev kill check test bench clean fmt clippy doc dup-check build

help:
	@echo "ReduntDB development targets:"
	@echo "  make / make install  install missing toolchain + dependencies (rust, protoc, jscpd, gh)"
	@echo "  make dev     start the dev harness on port $(DEV_PORT) (kills previous first)"
	@echo "  make kill    stop dev processes started by 'make dev'"
	@echo "  make check   deterministic quality gate (fmt + clippy + doc + build + test + dup-check)"
	@echo "  make test    run the test suite"
	@echo "  make bench   run criterion benchmarks"
	@echo "  make fmt     format the code"
	@echo "  make clippy  run clippy with -D warnings"
	@echo "  make doc     build docs with -D warnings"
	@echo "  make dup-check  detect duplicate code (jscpd, threshold from .jscpd.json)"
	@echo "  make build   build (release)"
	@echo "  make clean   remove build artifacts"

# --- environment lifecycle -------------------------------------------------

# Idempotent: installs only what is missing (see scripts/bootstrap.sh).
install:
	@bash scripts/bootstrap.sh

# --- development lifecycle -------------------------------------------------

dev: kill
	@echo "[make dev] building workspace..."
	@$(CARGO) build --workspace
	@echo "[make dev] starting $(BIN) on port $(DEV_PORT) (pid -> $(PID_FILE), log -> $(LOG_FILE))"
	@nohup env DEV_PORT=$(DEV_PORT) DEV_DIR=$(DEV_DIR) ./target/debug/$(BIN) >"$(LOG_FILE)" 2>&1 & echo $$! > "$(PID_FILE)"
	@sleep 1
	@if kill -0 "$$(cat $(PID_FILE))" 2>/dev/null; then \
		echo "[make dev] running: pid $$(cat $(PID_FILE))"; \
	else \
		echo "[make dev] $(BIN) exited early; see $(LOG_FILE):"; \
		cat "$(LOG_FILE)"; rm -f "$(PID_FILE)"; exit 1; \
	fi

kill:
	@if [ -f "$(PID_FILE)" ]; then \
		PID="$$(cat $(PID_FILE))"; \
		if kill -0 "$$PID" 2>/dev/null; then \
			echo "[make kill] stopping pid $$PID"; \
			kill "$$PID" 2>/dev/null || true; \
			sleep 1; \
			kill -9 "$$PID" 2>/dev/null || true; \
		else \
			echo "[make kill] stale pid file ($$PID not running)"; \
		fi; \
		rm -f "$(PID_FILE)"; \
	else \
		echo "[make kill] nothing to stop"; \
	fi

# --- quality gate ----------------------------------------------------------

# The single deterministic gate (see scripts/quality-gate.sh for the stages).
# GitHub PR CI runs exactly this, so local and CI results are identical.
check:
	@bash scripts/quality-gate.sh

test:
	@$(CARGO) test --all-features --locked

bench:
	@$(CARGO) bench --locked

# --- individual tools ------------------------------------------------------

fmt:
	@$(CARGO) fmt --all

clippy:
	@$(CARGO) clippy --all-targets --all-features --locked -- -D warnings

doc:
	@RUSTDOCFLAGS="-D warnings" $(CARGO) doc --workspace --no-deps --all-features --locked

# Duplicate-code detection. Requires `jscpd` on PATH (or Node's `npx`).
# Fails when duplication exceeds the threshold in .jscpd.json.
dup-check:
	@command -v jscpd >/dev/null 2>&1 && jscpd || npx --yes jscpd@4.3.0

build:
	@$(CARGO) build --release --locked

clean:
	@rm -f "$(PID_FILE)" "$(LOG_FILE)"
	@rm -rf "$(DEV_DIR)"
	@$(CARGO) clean
