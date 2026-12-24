#!/usr/bin/env bash
# Runs a command against a throwaway PipeWire session: its own pipewire, wireplumber
# (without hardware monitors) and pipewire-pulse, in a temporary runtime directory and on
# a private D-Bus session. Tests can then change defaults and move streams without
# touching the audio of the person at the keyboard.
#
#   crates/deck-routing/tests/private-pipewire.sh cargo test -p deck-routing -- --ignored
set -euo pipefail

if [[ $# -eq 0 ]]; then
    echo "usage: $0 COMMAND [ARGS...]" >&2
    exit 2
fi
if [[ -z "${RIZZY_PRIVATE_BUS:-}" ]]; then
    RIZZY_PRIVATE_BUS=1 exec dbus-run-session -- "$0" "$@"
fi

root="$(mktemp -d "${TMPDIR:-/tmp}/rizzy-pw.XXXXXX")"
pids=()
cleanup() {
    for ((i = ${#pids[@]} - 1; i >= 0; i--)); do kill "${pids[i]}" 2>/dev/null || true; done
    wait 2>/dev/null || true
    rm -rf "$root"
}
trap cleanup EXIT
mkdir -m 700 "$root/run" "$root/config" "$root/state"

session=(env -u PIPEWIRE_REMOTE -u PULSE_SERVER "XDG_RUNTIME_DIR=$root/run" "PIPEWIRE_RUNTIME_DIR=$root/run" "XDG_CONFIG_HOME=$root/config"
    "XDG_STATE_HOME=$root/state")

wait_for() {
    for _ in $(seq 100); do
        if "$@" >/dev/null 2>&1; then return 0; fi
        sleep 0.1
    done
    echo "timed out waiting for: $*" >&2
    cat "$root"/*.log >&2
    return 1
}

"${session[@]}" pipewire >"$root/pipewire.log" 2>&1 &
pids+=($!)
wait_for test -S "$root/run/pipewire-0"
"${session[@]}" wireplumber -p policy >"$root/wireplumber.log" 2>&1 &
pids+=($!)
"${session[@]}" pipewire-pulse >"$root/pulse.log" 2>&1 &
pids+=($!)
wait_for "${session[@]}" pactl info
wait_for "${session[@]}" pw-metadata 0 default.audio.sink

# Only the audio session is private; the command keeps its own config directories.
XDG_RUNTIME_DIR="$root/run" PIPEWIRE_RUNTIME_DIR="$root/run" RIZZY_PRIVATE_PIPEWIRE=1 \
    env -u PIPEWIRE_REMOTE -u PULSE_SERVER "$@"
