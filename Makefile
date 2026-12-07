APP_ID     ?= tech.jptr.jmail
MANIFEST   ?= tech.jptr.jmail.yaml
BUILD_DIR  ?= build-dir
STATE_DIR  ?= .flatpak-builder
CARGO      ?= cargo
TARGET_DIR ?= $(or $(CARGO_TARGET_DIR),target)

ifeq ($(OS),Windows_NT)
PREFIX     ?= $(LOCALAPPDATA)/Jmail
else
PREFIX     ?= $(HOME)/.local
endif

.PHONY: help flatpak flatpak-sources run run-debug install test mock clean

help: ## Show this help
	@grep -E '^[a-zA-Z_-]+:.*?## .*$$' $(MAKEFILE_LIST) | \
		awk 'BEGIN {FS = ":.*?## "}; {printf "  \033[36m%-10s\033[0m %s\n", $$1, $$2}'

flatpak: flatpak-sources ## Build and install the Flatpak
	flatpak-builder --user --install --force-clean --assumeyes \
		--disable-rofiles-fuse --state-dir=$(STATE_DIR) $(BUILD_DIR) $(MANIFEST)

flatpak-sources:
	$(CARGO) vendor --locked build-aux/flatpak/vendor > build-aux/flatpak/cargo-config.toml

run: ## Run an optimized local build
	$(CARGO) run --locked --release --target-dir "$(TARGET_DIR)" -p jmail-ui

run-debug: ## Run the app with debug assertions and symbols
	$(CARGO) run --locked --target-dir "$(TARGET_DIR)" -p jmail-ui

install: ## Build and install Jmail for the current user
	$(CARGO) install --locked --force --path crates/jmail-ui --target-dir "$(TARGET_DIR)" --root "$(PREFIX)"
ifeq ($(OS),Windows_NT)
	powershell.exe -NoProfile -ExecutionPolicy Bypass -File build-aux/install-shortcut.ps1 -Prefix "$(PREFIX)"
else
	install -Dm644 data/$(APP_ID).desktop "$(PREFIX)/share/applications/$(APP_ID).desktop"
	install -Dm644 data/icons/hicolor/scalable/apps/$(APP_ID).svg "$(PREFIX)/share/icons/hicolor/scalable/apps/$(APP_ID).svg"
	install -Dm644 data/$(APP_ID).metainfo.xml "$(PREFIX)/share/metainfo/$(APP_ID).metainfo.xml"
endif

test: ## Run the core test suite
	$(CARGO) test -p jmail-core

mock: ## Run the mock IMAP server
	$(CARGO) run -p jmail-mock-imap

clean: ## Remove Flatpak build and state directories
	rm -rf $(BUILD_DIR) $(STATE_DIR)
