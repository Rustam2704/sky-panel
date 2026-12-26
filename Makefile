# sky-panel: the owner's top panel. Its own project since 27.11.2026 (moved out of setup/rust/sky-panel).
# `make test` = everything that must pass before an install or a release; `make install` installs this tree as a build of its own.
.PHONY: test build install bench-check vendor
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
	cargo clippy --locked --workspace --all-targets -- -D warnings
	# the Telegram client is off by default; it still has to build
	cargo clippy --locked --all-targets --features telegram -- -D warnings

build:
	cargo build --release --locked

# Installs this tree as a build of its own under ~/.local/share/sky-panel/versions/, next to the one before it, and makes
# it the installed build (the link ~/.local/bin/sky-panel, the unit in ~/.local/share/systemd/user): the update engine's
# layout, so `sky-panel update --back` returns to the build before. Nothing is restarted here: the running panel keeps
# its build until `systemctl --user restart sky-panel.service`.
# The pictures of private/ (not in this repository: they may not be published) go to the panel's own share folder beside the
# builds; a person's own folders there stay.
OWN_SHARE := $(or $(XDG_DATA_HOME),$(HOME)/.local/share)/sky-panel
install:
	cargo run --release --locked -p xtask -- install
	@if [ -d private/share ]; then mkdir -p "$(OWN_SHARE)" && cp -r private/share/. "$(OWN_SHARE)/" && echo "private pictures: $(OWN_SHARE)"; fi
