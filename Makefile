# ReduntDB — Phase 0 Makefile
#
# Required contract (PLAN.md §16):
#   make dev    start development processes (MUST call `make kill` first)
#   make kill   terminate processes started by development commands
#   make check  formatting + linting + type checking + tests
# Plus useful extras: test, bench, clean, fmt, clippy, build.
#
# NOTE: Phase 0 is currently in the *documentation stage*. There is no Rust
# workspace (no Cargo.toml) yet, so the code targets below detect this and report
# it instead of failing. They become fully active once `crates/` is scaffolded.

SHELL := /bin/bash
.DEFAULT_GOAL := help

DEV_PORT ?= 7878
PID_FILE ?= .redunt-dev.pid
LOG_FILE ?= .redunt-dev.log
BIN      ?= redunt-server

CARGO   := cargo
WORKSPACE_READY := $(wildcard Cargo.toml)

.PHONY: help dev kill check test bench clean fmt clippy build

help:
	@echo "ReduntDB development targets:"
	@echo "  make dev     start the dev server on port $(DEV_PORT) (kills previous first)"
	@echo "  make kill    stop dev processes started by 'make dev'"
	@echo "  make check   fmt-check + clippy (-D warnings) + tests"
	@echo "  make test    run the test suite"
	@echo "  make bench   run criterion benchmarks"
	@echo "  make fmt     format the code"
	@echo "  make clippy  run clippy with -D warnings"
	@echo "  make build   build (release)"
	@echo "  make clean   remove build artifacts"

# --- development lifecycle -------------------------------------------------

dev: kill
ifeq ($(WORKSPACE_READY),)
	@echo "[make dev] No Cargo.toml found: ReduntDB is in the Phase 0 documentation stage."
	@echo "[make dev] Rust prototypes have not been scaffolded yet. See docs/plans/architecture/phase-1-roadmap.md."
else
	@echo "[make dev] building workspace..."
	@$(CARGO) build -p redunt-server
	@echo "[make dev] starting $(BIN) on port $(DEV_PORT) (pid -> $(PID_FILE), log -> $(LOG_FILE))"
	@if [ -f "$(PID_FILE)" ] && kill -0 "$$(cat $(PID_FILE))" 2>/dev/null; then \
		echo "[make dev] already running: $$(cat $(PID_FILE))"; \
	else \
		nohup env DEV_PORT=$(DEV_PORT) ./target/debug/$(BIN) >"$(LOG_FILE)" 2>&1 & echo $$! > "$(PID_FILE)"; \
		echo "[make dev] started pid $$(cat $(PID_FILE))"; \
	fi
endif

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

check:
ifeq ($(WORKSPACE_READY),)
	@echo "[make check] No Cargo.toml found: nothing to check in the documentation stage."
	@echo "[make check] (Would run: cargo fmt --check, cargo clippy -- -D warnings, cargo test.)"
else
	@$(CARGO) fmt --all -- --check
	@$(CARGO) clippy --all-targets --all-features -- -D warnings
	@$(CARGO) test --all-features
endif

test:
ifeq ($(WORKSPACE_READY),)
	@echo "[make test] No Cargo.toml found: nothing to test yet."
else
	@$(CARGO) test --all-features
endif

bench:
ifeq ($(WORKSPACE_READY),)
	@echo "[make bench] No Cargo.toml found: benchmarks not implemented yet."
	@echo "[make bench] See docs/plans/benchmarks/methodology.md (no results until real runs exist)."
else
	@$(CARGO) bench
endif

# --- individual tools ------------------------------------------------------

fmt:
ifeq ($(WORKSPACE_READY),)
	@echo "[make fmt] No Cargo.toml found."
else
	@$(CARGO) fmt --all
endif

clippy:
ifeq ($(WORKSPACE_READY),)
	@echo "[make clippy] No Cargo.toml found."
else
	@$(CARGO) clippy --all-targets --all-features -- -D warnings
endif

build:
ifeq ($(WORKSPACE_READY),)
	@echo "[make build] No Cargo.toml found."
else
	@$(CARGO) build --release
endif

clean:
	@rm -f "$(PID_FILE)" "$(LOG_FILE)"
ifeq ($(WORKSPACE_READY),)
	@echo "[make clean] No Cargo.toml found."
else
	@$(CARGO) clean
endif
