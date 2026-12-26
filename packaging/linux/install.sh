#!/usr/bin/env bash
# Installs a built rizzy-deck with its launcher entry and icon.
#
#   packaging/linux/install.sh [binary]       install into $PREFIX (default: ~/.local)
#   packaging/linux/install.sh --uninstall    remove what this script installed
#
# The same script is in the downloaded archive, beside the program: ./install.sh
#
# DESTDIR is put before every path, for building a package. Settings and content of the user are
# never touched.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
if [[ -f "$HERE/rizzy-deck.svg" ]]; then
  # Unpacked from the archive that scripts/build-tarball.sh makes: everything is beside this script.
  PROGRAM="$HERE/rizzy-deck"
  PICTURE="$HERE/rizzy-deck.svg"
  LICENSES="$HERE/licenses"
else
  ROOT="$(cd "$HERE/../.." && pwd)"
  PROGRAM="${CARGO_TARGET_DIR:-$ROOT/target}/release/rizzy-deck"
  PICTURE="$ROOT/packaging/rizzy-deck.svg"
  LICENSES="$ROOT/crates/deck-emoji/data"
fi
PREFIX="${PREFIX:-$HOME/.local}"
DEST="${DESTDIR:-}$PREFIX"

BINARY="$DEST/bin/rizzy-deck"
ENTRY="$DEST/share/applications/rizzy-deck.desktop"
ICON="$DEST/share/icons/hicolor/scalable/apps/rizzy-deck.svg"

# The names and aliases in the emoji picker are under these, which ask to come along.
NOTICES="$DEST/share/licenses/rizzy-deck"

refresh() {
  # Not needed to work, but a running desktop may see the change sooner.
  if [[ -z "${DESTDIR:-}" ]] && command -v update-desktop-database >/dev/null; then
    update-desktop-database "$DEST/share/applications" 2>/dev/null || true
  fi
}

if [[ "${1:-}" == "--uninstall" ]]; then
  rm -f "$BINARY" "$ENTRY" "$ICON"
  rm -f "$NOTICES/emoji-unicode.txt" "$NOTICES/emoji-aliases.txt"
  rmdir "$NOTICES" 2>/dev/null || true
  refresh
  echo "Removed rizzy-deck from $DEST. Settings and content are still there."
  exit 0
fi

BUILT="${1:-$PROGRAM}"
if [[ ! -x "$BUILT" ]]; then
  echo "error: there is no program at $BUILT" >&2
  echo "Build it with: cargo build --release -p rizzy-deck" >&2
  exit 1
fi

# Under another name first: the program may be running.
install -Dm755 "$BUILT" "$BINARY.new"
mv -f "$BINARY.new" "$BINARY"
install -Dm644 "$PICTURE" "$ICON"
install -Dm644 "$LICENSES/LICENSE-UNICODE.txt" "$NOTICES/emoji-unicode.txt"
install -Dm644 "$LICENSES/LICENSE-ALIASES.txt" "$NOTICES/emoji-aliases.txt"
# With the whole path, since a desktop does not always have ~/.local/bin in its PATH.
install -d "$(dirname "$ENTRY")"
sed "s|^Exec=rizzy-deck|Exec=\"$PREFIX/bin/rizzy-deck\"|" "$HERE/rizzy-deck.desktop" >"$ENTRY"
chmod 644 "$ENTRY"
refresh

echo "Installed:"
echo "  $BINARY"
echo "  $ENTRY"
echo "  $ICON"
echo "  $NOTICES"
