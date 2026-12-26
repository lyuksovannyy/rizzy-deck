#!/usr/bin/env bash
# Runs a command against a throwaway PipeWire session: its own pipewire, wireplumber
# (without hardware monitors) and pipewire-pulse, in a temporary runtime directory and on
# a private D-Bus session. Tests can then change defaults and move streams without
# touching the audio of the person at the keyboard.
#
# The command can stop and start the servers, to see what happens when one is gone:
# "$RIZZY_PRIVATE_CONTROL" stop|start pipewire|wireplumber|pipewire-pulse
#
#   crates/deck-routing/tests/private-pipewire.sh cargo test -p deck-routing -- --ignored
set -euo pipefail

if [[ $# -eq 0 ]]; then
    echo "usage: $0 COMMAND [ARGS...]" >&2
    exit 2
fi
if [[ -z "${RIZZY_PRIVATE_BUS:-}" ]]; then
    # Without the virtual file systems of the desktop, whose daemon would start on this bus and reach
    # for the user's own runtime directory.
    GIO_USE_VFS=local RIZZY_PRIVATE_BUS=1 exec dbus-run-session -- "$0" "$@"
fi

root="$(mktemp -d "${TMPDIR:-/tmp}/rizzy-pw.XXXXXX")"
control="$root/control"
cleanup() {
    for server in pipewire-pulse wireplumber pipewire; do "$control" stop "$server" || true; done
    rm -rf "$root"
}
trap cleanup EXIT
mkdir -m 700 "$root/run" "$root/config" "$root/state"

cat >"$control" <<EOF
#!/usr/bin/env bash
set -euo pipefail
root="$root"
EOF
cat >>"$control" <<'EOF'
action="$1" server="$2" pid_file="$root/$2.pid"
case "$action" in
stop)
    [[ -f "$pid_file" ]] || exit 0
    pid="$(<"$pid_file")"
    rm -f "$pid_file"
    kill "$pid" 2>/dev/null || exit 0
    for _ in $(seq 100); do
        [[ "$(ps -o stat= -p "$pid" 2>/dev/null)" == [!Z]* ]] || exit 0
        sleep 0.05
    done
    kill -9 "$pid" 2>/dev/null || true
    ;;
start)
    command=("$server")
    if [[ "$server" == wireplumber ]]; then command+=(-p policy); fi
    env -u PIPEWIRE_REMOTE -u PULSE_SERVER XDG_RUNTIME_DIR="$root/run" \
        PIPEWIRE_RUNTIME_DIR="$root/run" XDG_CONFIG_HOME="$root/config" \
        XDG_STATE_HOME="$root/state" "${command[@]}" >>"$root/$server.log" 2>&1 </dev/null &
    echo $! >"$pid_file"
    ;;
*) exit 2 ;;
esac
EOF
chmod +x "$control"

session=(env -u PIPEWIRE_REMOTE -u PULSE_SERVER "XDG_RUNTIME_DIR=$root/run" "PIPEWIRE_RUNTIME_DIR=$root/run")

wait_for() {
    for _ in $(seq 100); do
        if "$@" >/dev/null 2>&1; then return 0; fi
        sleep 0.1
    done
    echo "timed out waiting for: $*" >&2
    cat "$root"/*.log >&2
    return 1
}

"$control" start pipewire
wait_for test -S "$root/run/pipewire-0"
"$control" start wireplumber
"$control" start pipewire-pulse
wait_for "${session[@]}" pactl info
wait_for "${session[@]}" pw-metadata 0 default.audio.sink

# Only the audio session is private; the command keeps its own config directories.
XDG_RUNTIME_DIR="$root/run" PIPEWIRE_RUNTIME_DIR="$root/run" RIZZY_PRIVATE_PIPEWIRE=1 \
    RIZZY_PRIVATE_CONTROL="$control" \
    env -u PIPEWIRE_REMOTE -u PULSE_SERVER "$@"
