#!/bin/sh
# Tries the clipboard backends of deck-clipboard against a real compositor, without touching the
# clipboard of the session this is started from: it runs KWin without a screen, with an XWayland, a
# D-Bus session and a runtime folder of its own, and points the example at those.
#
# usage: scripts/clipboard-session.sh [command...]
#
# With a command, runs that inside the session instead. Needs kwin_wayland and dbus-run-session.
set -eu

if [ "${1:-}" = --inside ]; then
    shift
    # KWin sets WAYLAND_DISPLAY and DISPLAY to its own.
    case "${XDG_RUNTIME_DIR}" in
        "${RIZZY_DECK_SESSION_DIR}"/*) ;;
        *) echo "not in a session of its own" >&2; exit 1 ;;
    esac
    status=0
    if [ $# -gt 0 ]; then
        "$@" || status=$?
    else
        echo "== Wayland"
        "$RIZZY_DECK_SESSION_EXAMPLE" || status=$?
        echo "== X11"
        env -u WAYLAND_DISPLAY "$RIZZY_DECK_SESSION_EXAMPLE" || status=$?
    fi
    echo "$status" >"$RIZZY_DECK_SESSION_DIR/status"
    exit "$status"
fi

here=$(cd "$(dirname "$0")/.." && pwd)
if [ $# -eq 0 ]; then
    cd "$here"
    cargo build -p deck-clipboard --example session
    RIZZY_DECK_SESSION_EXAMPLE="${CARGO_TARGET_DIR:-$here/target}/debug/examples/session"
    export RIZZY_DECK_SESSION_EXAMPLE
fi

RIZZY_DECK_SESSION_DIR=$(mktemp -d)
export RIZZY_DECK_SESSION_DIR
trap 'rm -rf "$RIZZY_DECK_SESSION_DIR"' EXIT
mkdir -m 700 "$RIZZY_DECK_SESSION_DIR/run" "$RIZZY_DECK_SESSION_DIR/home"

script="$here/scripts/clipboard-session.sh"
inner=$RIZZY_DECK_SESSION_DIR/inner
# KWin splits its argument at spaces, so the command goes into a file.
{
    echo '#!/bin/sh'
    printf 'exec "%s" --inside' "$script"
    for word in "$@"; do
        printf " '%s'" "$(printf %s "$word" | sed "s/'/'\\\\''/g")"
    done
    echo
} >"$inner"
chmod +x "$inner"
# A bus that starts no services: the portals and wallets of the system find no desktop here and crash.
cat >"$RIZZY_DECK_SESSION_DIR/bus.conf" <<'END'
<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:tmpdir=/tmp</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
END

env -u WAYLAND_DISPLAY -u WAYLAND_SOCKET -u DISPLAY -u XAUTHORITY -u DBUS_SESSION_BUS_ADDRESS \
    HOME="$RIZZY_DECK_SESSION_DIR/home" \
    XDG_RUNTIME_DIR="$RIZZY_DECK_SESSION_DIR/run" \
    XDG_CONFIG_HOME="$RIZZY_DECK_SESSION_DIR/home/.config" \
    XDG_DATA_HOME="$RIZZY_DECK_SESSION_DIR/home/.local/share" \
    XDG_CACHE_HOME="$RIZZY_DECK_SESSION_DIR/home/.cache" \
    RIZZY_DECK_HOME="$RIZZY_DECK_SESSION_DIR/home/deck" \
    RIZZY_DECK_NO_INPUT_DEVICES=1 \
    RIZZY_DECK_CLIPBOARD_TEST=1 \
    KWIN_COMPOSE=Q \
    dbus-run-session --config-file "$RIZZY_DECK_SESSION_DIR/bus.conf" -- kwin_wayland --virtual --xwayland --no-lockscreen --no-global-shortcuts \
    --socket rizzy-deck-test --exit-with-session "$inner" 2>"$RIZZY_DECK_SESSION_DIR/kwin.log" ||
    true

if [ ! -f "$RIZZY_DECK_SESSION_DIR/status" ]; then
    cat "$RIZZY_DECK_SESSION_DIR/kwin.log" >&2
    exit 1
fi
exit "$(cat "$RIZZY_DECK_SESSION_DIR/status")"
