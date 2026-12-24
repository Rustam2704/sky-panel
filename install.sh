#!/bin/sh
# sky-panel — first install.
#
#   curl -fsSL https://github.com/Rustam2704/sky-panel/releases/latest/download/install.sh | sh
#
# This script is glue only: it finds the newest release for this machine, downloads and unpacks it, and hands it to
# the release's own installer (`sky-panel install`), which puts the build under ~/.local/share/sky-panel/versions/,
# links the program into ~/.local/bin and installs and enables the systemd user unit sky-panel.service.
# What this first install trusts: GitHub and the TLS connection to it, like any install script. (The installer
# checks every file against the list inside the same archive — that catches a damaged download, not a forged one.)
# From then on the program trusts only releases signed with the keys compiled into it.
# Later updates are the program's own: «Update» in the panel's settings window, or `sky-panel update`.
# Nothing is installed system-wide and nothing needs root. The install does not start or restart the panel.
#
# Everything is inside main(), called by the last line: `curl | sh` runs what has arrived so far, and a download that breaks off in the
# middle then runs nothing.

main() {
  set -eu

  REPO=https://github.com/Rustam2704/sky-panel
  say() { printf 'sky-panel install: %s\n' "$*" >&2; }
  die() { say "$*"; exit 1; }

  [ "$(uname -s)" = Linux ] || die "sky-panel runs on Linux only (this is $(uname -s))"
  case "$(uname -m)" in
    x86_64)
      PLATFORM=x86_64-v3-linux-gnu
      grep -qw avx2 /proc/cpuinfo || die "this CPU has no AVX2 and the published build needs it; build from source: $REPO"
      ;;
    aarch64) PLATFORM=aarch64-linux-gnu ;;
    *) die "there is no published build for $(uname -m); build from source: $REPO" ;;
  esac

  # The published builds are made on Debian 12 and need glibc 2.35 or newer.
  LIBC=$(getconf GNU_LIBC_VERSION 2>/dev/null | awk '{ print $2 }')
  [ -n "$LIBC" ] || die "this system does not use glibc; the published build needs glibc 2.35 or newer (build from source: $REPO)"
  echo "$LIBC" | awk -F. '{ exit !($1 > 2 || ($1 == 2 && $2 >= 35)) }' \
    || die "this system has glibc $LIBC; the published build needs 2.35 or newer (build from source: $REPO)"

  systemctl --user show-environment >/dev/null 2>&1 \
    || die "the systemd user manager does not answer (systemctl --user); the panel runs as the user unit sky-panel.service"
  for tool in curl tar; do
    command -v "$tool" >/dev/null 2>&1 || die "'$tool' is needed for the install and was not found"
  done

  # The newest release: the address of "latest" redirects to its tag.
  LATEST=$(curl -fsSLI -o /dev/null -w '%{url_effective}' "$REPO/releases/latest") \
    || die "GitHub could not be reached ($REPO/releases/latest)"
  VERSION=${LATEST##*/v}
  case "$VERSION" in
    ''|*[!0-9.]*) die "could not tell the newest release from $LATEST" ;;
  esac

  CACHE=${XDG_CACHE_HOME:-$HOME/.cache}
  mkdir -p "$CACHE"
  WORK=$(mktemp -d "$CACHE/sky-panel-install.XXXXXX")
  trap 'rm -rf "$WORK"' EXIT INT TERM
  ARCHIVE=sky-panel-$VERSION-$PLATFORM.tar.gz
  say "downloading sky-panel $VERSION for $PLATFORM"
  curl -fSL --progress-bar "$REPO/releases/download/v$VERSION/$ARCHIVE" -o "$WORK/$ARCHIVE" \
    || die "release $VERSION has no build for $PLATFORM, or the download failed ($REPO/releases/tag/v$VERSION)"
  mkdir "$WORK/package"
  tar -xzf "$WORK/$ARCHIVE" -C "$WORK/package" || die "the downloaded archive could not be unpacked"

  # The panel needs these libraries from the system; say which are missing instead of failing at its first start.
  MISSING=$(ldd "$WORK/package/sky-panel" 2>/dev/null | awk '/not found/ { print $1 }' | tr '\n' ' ')
  [ -z "$MISSING" ] || die "these libraries are missing on this system: $MISSING(install them with the system's package manager and run this again)"

  "$WORK/package/sky-panel" install "$WORK/package"

  say "done: the panel starts with the next graphical session; to start it now: systemctl --user start sky-panel.service"
  say "(a panel that already runs keeps its build until: systemctl --user restart sky-panel.service)"
}

main "$@"
