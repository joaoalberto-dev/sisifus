# Shortcuts for installing Sisifus from this repository. CI is `cargo xtask ci`.

.DEFAULT_GOAL := help
.PHONY: help install install-cli install-ui uninstall

help: ## Show this list
	@awk -F ':.*## ' '/^[a-z-]+:.*## / { printf "  %-14s %s\n", $$1, $$2 }' Makefile

install: install-cli install-ui ## Install or update both binaries

install-cli: ## Install or update sisifus-cli
	cargo install --locked --path crates/sisifus-cli

install-ui: ## Install or update sisifus-ui
	cargo install --locked --path crates/sisifus-ui

uninstall: ## Remove both binaries, but keep settings, keys and sessions
	cargo uninstall sisifus-cli sisifus-ui
