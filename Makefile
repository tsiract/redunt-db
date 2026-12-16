# ReduntDB — Phase 0 Makefile
#
# Required contract (PLAN.md §16; docs/plans/architecture/rust-architecture.md §8):
#   make dev    start the development process (MUST call `make kill` first)
#   make kill   terminate processes started by development commands (PID-scoped,
#               never pattern-matches process names, so unrelated processes are safe)
#   make check  formatting + linting + compilation + tests (the single CI gate)
# Plus useful extras: test, bench, clean, fmt, clippy, build.
#
# The workspace now exists, so every target below runs a real command — there are
# no "nothing to do" no-op branches.

SHELL := /bin/bash
.DEFAULT_GOAL := help

DEV_PORT ?= 7878
DEV_DIR  ?= .redunt-dev
PID_FILE ?= .redunt-dev.pid
LOG_FILE ?= .redunt-dev.log
BIN      ?= redunt-server

CARGO := cargo

.PHONY: help dev kill check test bench clean fmt clippy build

help:
	@echo "ReduntDB development targets:"
	@echo "  make dev     start the dev harness on port $(DEV_PORT) (kills previous first)"
	@echo "  make kill    stop dev processes started by 'make dev'"
	@echo "  make check   fmt-check + clippy (-D warnings) + build + tests"
	@echo "  make test    run the test suite"
	@echo "  make bench   run criterion benchmarks"
	@echo "  make fmt     format the code"
	@echo "  make clippy  run clippy with -D warnings"
	@echo "  make build   build (release)"
	@echo "  make clean   remove build artifacts"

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

check:
	@$(CARGO) fmt --all -- --check
	@$(CARGO) clippy --all-targets --all-features -- -D warnings
	@$(CARGO) build --workspace --all-features
	@$(CARGO) test --all-features

test:
	@$(CARGO) test --all-features

bench:
	@$(CARGO) bench

# --- individual tools ------------------------------------------------------

fmt:
	@$(CARGO) fmt --all

clippy:
	@$(CARGO) clippy --all-targets --all-features -- -D warnings

build:
	@$(CARGO) build --release

clean:
	@rm -f "$(PID_FILE)" "$(LOG_FILE)"
	@rm -rf "$(DEV_DIR)"
	@$(CARGO) clean
