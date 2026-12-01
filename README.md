# sky-panel

The top panel of one person's Linux desktop, in pure Rust: a bar on every screen (KDE Plasma's KWin, Wayland, layer-shell)
with a dock, a workspace strip, a tray, its own menus (network and Bluetooth, sound, power, clock and calendar, weather,
session), on-screen displays and settings windows. No toolkit: Wayland through `smithay-client-toolkit`, drawing with
`tiny-skia`, text with FreeType, D-Bus with `zbus`.

It is written for its owner's desktop and is published as it is: the look is his, and several items show data that other
programs of that desktop provide (system load, network quality, keyboard layout). On another machine the panel starts with
the theme compiled into it; what those programs would feed stays empty. Nothing here adapts it to other desktops.

## Build

```sh
# Arch names; FreeType 2.12 or newer
sudo pacman -S --needed base-devel pkgconf freetype2 libpulse libxkbcommon wayland
cargo build --release --locked
```

`make install` builds the release and installs it as a build of its own under `~/.local/share/sky-panel/versions/`, with
the link `~/.local/bin/sky-panel` and the systemd user unit `sky-panel.service`. The running panel is replaced only by
`systemctl --user restart sky-panel.service`.

## Releases and updates

A published build is installed with

```sh
curl -fsSL https://github.com/Rustam2704/sky-panel/releases/latest/download/install.sh | sh
```

and updates itself: `sky-panel update` downloads the newest release, checks its signature against the keys compiled into
the program (`src/update-keys.txt`), installs it next to the running build and restarts the panel on it; a build that does
not come up is taken back. `sky-panel update --check` only looks, `sky-panel update --back` returns to the build before.
The update code is the shared engine of [rustam](https://github.com/Rustam2704/rustam).

A release is built by GitHub (`.github/workflows/release.yml`: x86-64 with AVX2 and ARM64, left as a draft) and signed and
published from the owner's machine with `cargo run -p xtask -- publish`.

## Tests

`cargo test --locked` runs what needs nothing but this repository. `make test` adds the bench's own checks, `cargo clippy
-D warnings` and, through the feature `owner-samples`, the tests that compare pictures with samples recorded on the owner's
machine or need the Consolas font; without the feature those are listed as ignored.

## What is where

- `src/`, `tests/`, `examples/`, `protocols/` — the crate: the library `sky_panel` and the program `sky-panel`.
- `vendor/setup/` — files of the owner's desktop repository the panel is built with (theme, translations, the Diablo
  fonts, the dialog frame, weather pictures by [Meteocons](https://github.com/basmilius/weather-icons), MIT), with their
  list and origin commit.
- `protocols/` — Wayland protocol descriptions of KDE Plasma (LGPL-2.1-or-later) and wlroots (MIT); `protocols/SOURCES.txt`
  names where each comes from.
- `bench/` — scenarios that drive the panel on a separate KWin.
- `dist/sky-panel.service` — the systemd user unit, part of every build.
- `xtask/` — the release tool (`cargo run -p xtask -- --help`); `install.sh` — the first install of a published build.
