#!/usr/bin/env bash
# Runs a command in a desktop session of its own: a session bus, an unlocked, empty keyring and a
# virtual screen. Nothing touches the user's own keyring.
# Usage: scripts/test-linux.sh cargo test -p vietmail-platform-win
# Needs: dbus-daemon, gnome-keyring, xvfb.
set -euo pipefail
home=$(mktemp -d)
trap 'rm -rf "$home"' EXIT
export XDG_DATA_HOME="$home/data" XDG_RUNTIME_DIR="$home/run" XDG_CONFIG_HOME="$home/config"
mkdir -p "$XDG_DATA_HOME" "$XDG_CONFIG_HOME"
mkdir -m 700 "$XDG_RUNTIME_DIR"
unset WAYLAND_DISPLAY DBUS_SESSION_BUS_ADDRESS
# shellcheck disable=SC2016
dbus-run-session -- bash -c '
    printf "test\n" | gnome-keyring-daemon --unlock --components=secrets >/dev/null
    exec xvfb-run -a -s "-screen 0 1280x800x24" "$@"
' bash "$@"
