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

`make install` builds the release, puts the program into `~/.local/bin/sky-panel` and installs the systemd user unit
`sky-panel.service`. The running panel is replaced only by `systemctl --user restart sky-panel.service`.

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
- `units/sky-panel.service` — the systemd user unit.
