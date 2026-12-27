#!/bin/sh
# Runs a command in a headless KWin with its own D-Bus session, so that tests of typing and the
# clipboard do not touch the desktop. uinput devices do not reach it; use DECK_TEST_BACKEND=x11.
#
#   tests/nested.sh cargo test -p deck-input --test desktop -- --ignored --test-threads 1 types
#
# DECK_TEST_KWIN has more options for KWin, such as "--output-count 2 --scale 1.25".
set -eu
runtime="${XDG_RUNTIME_DIR:-/tmp}/d$$"
# Short, because the socket paths of Hyprland in there have to fit into 108 bytes.
mkdir -m 700 "$runtime"
trap 'fusermount3 -u "$runtime/gvfs" 2> /dev/null || true; rm -rf "$runtime" 2> /dev/null || true' EXIT
mkdir "$runtime/config"
# The keyboard layouts, such as "ru,us"; the first one is active.
printf '[Layout]\nUse=true\nLayoutList=%s\n' "${DECK_TEST_LAYOUTS:-us}" > "$runtime/config/kxkbrc"
# Xwayland hands XTEST events to KWin, which asks the person first unless told otherwise.
printf '[Xwayland]\nXwaylandEisNoPrompt=true\n' > "$runtime/config/kwinrc"
# A bus that starts no services: the portals and wallets of the system find no desktop here and crash.
cat > "$runtime/bus.conf" << 'END'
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
printf '#!/bin/sh\n"$@"\necho $? > "%s/status"\n' "$runtime" > "$runtime/run"
chmod +x "$runtime/run"
# KWin takes the session as one command line, so the arguments go through a file.
{
    echo '#!/bin/sh'
    printf 'exec "%s/run"' "$runtime"
    for argument in "$@"; do
        printf " '%s'" "$(printf %s "$argument" | sed "s/'/'\\\\''/g")"
    done
    echo
} > "$runtime/session"
chmod +x "$runtime/session"
env -u DISPLAY -u WAYLAND_DISPLAY \
    XDG_RUNTIME_DIR="$runtime" XDG_CONFIG_HOME="$runtime/config" \
    DECK_NESTED=1 XDG_CURRENT_DESKTOP=KDE XDG_SESSION_TYPE=wayland GDK_DEBUG=no-portals GTK_A11Y=none QT_LOGGING_RULES='*=false' \
    dbus-run-session --config-file "$runtime/bus.conf" -- kwin_wayland --virtual --xwayland --no-lockscreen \
    ${DECK_TEST_KWIN:-} --socket wayland-deck --exit-with-session "$runtime/session"
exit "$(cat "$runtime/status")"
