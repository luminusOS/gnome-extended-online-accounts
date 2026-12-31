APP := gnome-extended-online-accounts
DESKTOP := org.luminusos.ExtendedOnlineAccounts.desktop
CARGO_TARGET_DIR ?= target
OUT := $(abspath $(CARGO_TARGET_DIR))
MODULES := $(shell pkg-config --variable=giomoduledir gio-2.0)
QUERY := $(shell command -v gio-querymodules-64 || command -v gio-querymodules)
export CARGO_TARGET_DIR

.PHONY: all check build-test check-session install rpm
all:
	GEOA_HELPER=/usr/libexec/$(APP) cargo build --locked --workspace --release

check:
	cargo fmt --all --check
	cargo clippy --locked --workspace --all-targets -- -D warnings
	cargo test --locked --workspace
	desktop-file-validate data/$(DESKTOP)
	LD_PRELOAD=libadwaita-1.so.0 gtk4-builder-tool validate src/window.ui

build-test:
	GEOA_HELPER="$(OUT)/debug/$(APP)" cargo build --locked --workspace
	install -Dm755 "$(OUT)/debug/libgeoa.so" "$(OUT)/session-modules/libgeoa.so"
	$(QUERY) "$(OUT)/session-modules"

check-session: build-test
	python3 -B tests/session.py --ui
	python3 -B tests/session.py "$(OUT)/session-modules" --ui
	python3 -B tests/session.py "$(OUT)/session-modules" --ui --drive
	python3 -B tests/session.py "$(OUT)/session-modules" --ui --services

install:
	test -n "$(MODULES)"
	install -Dm755 "$(OUT)/release/$(APP)" "$(DESTDIR)/usr/libexec/$(APP)"
	install -Dm755 "$(OUT)/release/libgeoa.so" "$(DESTDIR)$(MODULES)/libgeoa.so"
	install -Dm644 "data/$(DESKTOP)" "$(DESTDIR)/usr/share/applications/$(DESKTOP)"
	$(if $(DESTDIR),:,$(QUERY) "$(MODULES)")

rpm: all
	$(MAKE) install DESTDIR="$(OUT)/stage"
	rpmbuild -bb --define '_topdir $(OUT)/rpm' --define 'geoa_stage $(OUT)/stage' packaging/$(APP).spec
