SHELL := /bin/bash

TARGET ?= x86_64-unknown-linux-musl
MUSL_CC ?= musl-gcc
CC_VAR := CC_$(subst -,_,$(TARGET))
BIN := $(or $(CARGO_TARGET_DIR),target)/$(TARGET)/release/clush

.PHONY: build release package check fmt fmt-check clippy test docs docs-serve clean

build:
	$(CC_VAR)=$(MUSL_CC) cargo build --release --locked --target $(TARGET)

release: build
	@file "$(BIN)"
	@ls -lh "$(BIN)"

package:
	BIN="$(BIN)" TARGET="$(TARGET)" scripts/package-release.sh

check: fmt-check clippy test

fmt:
	cargo fmt --all

fmt-check:
	cargo fmt --all -- --check

clippy:
	cargo clippy --all-targets -- -D warnings

test:
	cargo test

docs:
	mkdocs build --strict --config-file site/mkdocs.yml

docs-serve:
	mkdocs serve --config-file site/mkdocs.yml

clean:
	cargo clean
	rm -rf dist site/dist site/.cache
