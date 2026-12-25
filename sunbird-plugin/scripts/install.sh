#!/usr/bin/env bash
# Builds the native library and installs the plugin into Sunbird's folder. Does not touch a
# running Discord.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
PLUGIN="$ROOT_DIR/sunbird-plugin/rizzy-deck-passthrough.js"

case "$(uname -s)-$(uname -m)" in
  Linux-x86_64)
    PLATFORM=linux-x86_64 LIBRARY=libdeck_sunbird_native.so EXTENSION=so
    DATA_DIR="${LIBDISCORD_DATA_DIR:-${XDG_DATA_HOME:-$HOME/.local/share}/discord-phoenix}"
    ;;
  Linux-aarch64)
    PLATFORM=linux-arm64 LIBRARY=libdeck_sunbird_native.so EXTENSION=so
    DATA_DIR="${LIBDISCORD_DATA_DIR:-${XDG_DATA_HOME:-$HOME/.local/share}/discord-phoenix}"
    ;;
  Darwin-*)
    PLATFORM="macos-$(uname -m)" LIBRARY=libdeck_sunbird_native.dylib EXTENSION=dylib
    DATA_DIR="${LIBDISCORD_DATA_DIR:-$HOME/Library/Application Support/libdiscord}"
    ;;
  MINGW*-x86_64 | MSYS*-x86_64)
    PLATFORM=windows-x86_64 LIBRARY=deck_sunbird_native.dll EXTENSION=dll
    DATA_DIR="$(cygpath "${LOCALAPPDATA:?}")/DiscordPhoenix"
    ;;
  *)
    echo "error: $(uname -s) on $(uname -m) is not supported" >&2
    exit 1
    ;;
esac
SUNBIRD_HOME="${SUNBIRD_HOME:-$DATA_DIR/sunbird}"

if [[ ! -d "$SUNBIRD_HOME" ]]; then
  echo "error: Sunbird is not installed: there is no $SUNBIRD_HOME" >&2
  echo "Install Sunbird first, or set SUNBIRD_HOME to its folder." >&2
  exit 1
fi

# As in crates/deck-sunbird-native/src/tap.rs.
if [[ "$PLATFORM" != linux-x86_64 ]]; then
  echo "warning: on $PLATFORM the plugin only tells who is in the call." >&2
  echo "  It can pass on voices, cameras and streams on 64-bit Linux PCs so far. To record a call" >&2
  echo "  here, add the window of Discord as a source in the recorder, and its sound through a" >&2
  echo "  channel of the mixer." >&2
fi

echo "==> Building the native library..."
cd "$ROOT_DIR"
TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/rizzy-deck/target}"
cargo build --release --package deck-sunbird-native --target-dir "$TARGET_DIR"
BUILT="$TARGET_DIR/release/$LIBRARY"
if [[ ! -f "$BUILT" ]]; then
  echo "error: there is no $BUILT" >&2
  exit 1
fi

if command -v sha256sum >/dev/null; then
  SHA256="$(sha256sum "$BUILT")"
else
  SHA256="$(shasum -a 256 "$BUILT")"
fi
SHA256="${SHA256%% *}"
# Git Bash marks names with special characters.
SHA256="${SHA256#\\}"

NATIVE_OUT="$SUNBIRD_HOME/native/$SHA256.$EXTENSION"
PLUGIN_OUT="$SUNBIRD_HOME/plugins/rizzy-deck-passthrough.js"
mkdir -p "$SUNBIRD_HOME/native" "$SUNBIRD_HOME/plugins"

# The version installed so far, for the hint about its library below.
OLD="$(sed -n 's/.*NATIVE_SHA256 = "\([0-9a-f]\{64\}\)".*/\1/p' "$PLUGIN_OUT" 2>/dev/null || true)"

# New files in place of the old ones: a running Discord may have those open.
install -m 755 "$BUILT" "$NATIVE_OUT.new"
mv -f "$NATIVE_OUT.new" "$NATIVE_OUT"
sed -e "s/__NATIVE_SHA256__/$SHA256/" -e "s/^\/\/ @platform .*/\/\/ @platform $PLATFORM/" \
  "$PLUGIN" >"$PLUGIN_OUT.new"
mv -f "$PLUGIN_OUT.new" "$PLUGIN_OUT"

echo
echo "Installed:"
echo "  Plugin:  $PLUGIN_OUT"
echo "  Native:  $NATIVE_OUT"
if [[ -n "$OLD" && "$OLD" != "$SHA256" ]]; then
  echo "  The previous library is not needed after the next start of Discord:"
  echo "           $SUNBIRD_HOME/native/$OLD.$EXTENSION"
fi
echo
echo "Next steps:"
echo "  1. Reload the plugins in Sunbird, or restart Discord Phoenix."
echo "  2. Allow native code for Rizzy Deck Passthrough when Sunbird asks."
if [[ -f "$SUNBIRD_HOME/plugins/call-recorder.js" ]]; then
  echo "  3. The Call Recorder is installed: if it is turned on and has recorded calls since"
  echo "     Discord started, no restart is needed. Otherwise restart Discord Phoenix once."
else
  echo "  3. Restart Discord Phoenix once: its media can only be tapped from the start."
fi
