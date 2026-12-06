#!/bin/sh
# build.sh <outdir>: generate the fake_input client stub from tools/spectre/fake-input/fake-input.xml and compile fake-input.
set -e
here=$(cd "$(dirname "$0")" && pwd); repo=$(cd "$here/../../../setup" && pwd); out=${1:?outdir}
mkdir -p "$out"
xml="$repo/tools/spectre/fake-input/fake-input.xml"
wayland-scanner client-header "$xml" "$out/fake-input-client.h"
wayland-scanner private-code "$xml" "$out/fake-input-protocol.c"
xdgxml=/usr/share/qt6/wayland/protocols/xdg-shell/xdg-shell.xml
[ -f "$xdgxml" ] || xdgxml=/usr/share/wayland-protocols/stable/xdg-shell/xdg-shell.xml
wayland-scanner client-header "$xdgxml" "$out/xdg-shell-client.h"
wayland-scanner private-code "$xdgxml" "$out/xdg-shell-protocol.c"
gcc -O1 -Wall -I"$out" -o "$out/input-probe" "$here/input-probe.c" "$out/xdg-shell-protocol.c" $(pkg-config --cflags --libs wayland-client)
gcc -O1 -Wall -I"$out" -o "$out/fake-input" "$here/fake-input.c" "$out/fake-input-protocol.c" $(pkg-config --cflags --libs wayland-client)
if [ "${PANEL_BENCH_SCENARIO:-}" = pen ]; then
    if [ -f /usr/include/kwin/core/inputdevice.h ] && [ -f /usr/include/kwin/input.h ] && [ -f /usr/include/kwin/plugin.h ]; then
        cmake -S "$here/kwin-pen" -B "$out/kwin-pen-build" -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX="$out"
        cmake --build "$out/kwin-pen-build" -j2
    else
        echo 'PEN_BUILD_SKIPPED=missing KWin development headers'
    fi
fi
