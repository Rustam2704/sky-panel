# sky-panel: the owner's top panel. Its own project since 27.11.2026 (moved out of setup/rust/sky-panel).
# `make test` = everything that must pass before an install; `make install` puts the release build and the unit in place.
.PHONY: test build install bench-check vendor
BIN := $(HOME)/.local/bin/sky-panel
UNIT := $(HOME)/.config/systemd/user/sky-panel.service

# the bench's own checkers need no display; the scenarios (bench/run.sh <scenario>) need setup's tools/kwin-bench
bench-check:
	python3 -m unittest discover -s bench -p 'test_*.py'

# The files of setup the panel is built with are copies under vendor/setup (list: vendor/setup/FILES; whole folders: strings,
# weather). `make vendor` takes them again from ../setup and records its commit; tests/vendor_fresh.rs fails while a copy is behind.
SETUP := ../setup
vendor:
	@test -d $(SETUP)/desktop || { echo "setup is not at $(SETUP)"; exit 1; }
	@{ cat vendor/setup/FILES; for d in desktop/share/sky-desktop/strings desktop/share/sky-desktop/weather; do (cd $(SETUP) && find $$d -maxdepth 1 -type f); done; } | sort -u > vendor/setup/FILES.new
	@mv -f vendor/setup/FILES.new vendor/setup/FILES
	@while read -r f; do install -D -m 644 "$(SETUP)/$$f" "vendor/setup/$$f"; done < vendor/setup/FILES
	@git -C $(SETUP) rev-parse HEAD > vendor/setup/ORIGIN
	@echo "vendor/setup: $$(wc -l < vendor/setup/FILES) files of setup $$(cut -c1-8 vendor/setup/ORIGIN)"

test: bench-check
	cargo test --locked --features owner-samples
	cargo clippy --locked --all-targets -- -D warnings

build:
	cargo build --release --locked

# The replaced program is kept in .backup/<time>/ (put it back with `install -m 755 .backup/<time>/sky-panel $(BIN)`).
# The running panel keeps the old program until `systemctl --user restart sky-panel.service`: nothing is restarted here.
install: build
	@if [ -f $(BIN) ] && ! cmp -s target/release/sky-panel $(BIN); then d=.backup/$$(date +%Y-%m-%d-%H%M%S); mkdir -p $$d && cp -p $(BIN) $$d/ && echo "kept the replaced program in $$d"; fi
	install -D -m 755 target/release/sky-panel $(BIN).new
	mv -f $(BIN).new $(BIN)
	@if ! cmp -s units/sky-panel.service $(UNIT); then install -D -m 644 units/sky-panel.service $(UNIT) && systemctl --user daemon-reload && echo "unit file replaced, manager reloaded"; fi
	systemctl --user enable sky-panel.service
	@echo "installed $(BIN); the running panel is the old one until: systemctl --user restart sky-panel.service"
