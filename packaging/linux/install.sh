#!/usr/bin/env bash
# Installs a built rizzy-deck with its launcher entry and icon. scripts/setup.sh does this, too, after
# it built the program.
#
#   packaging/linux/install.sh [binary]       install into $PREFIX (default: ~/.local)
#   packaging/linux/install.sh --uninstall    remove what this script installed
#
# Files that are already as they should be are left alone. DESTDIR is put before every path, for
# building a package. Settings and content of the user are never touched.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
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

CHANGED=no
put() { # mode, from, to
  if [[ -f "$3" ]] && cmp -s "$2" "$3"; then
    echo "  $3 (unchanged)"
    return
  fi
  # Under another name first: the program may be running.
  install -Dm"$1" "$2" "$3.new"
  mv -f "$3.new" "$3"
  CHANGED=yes
  echo "  $3"
}

case "${1:-}" in
  -h | --help)
    sed -n '2,/^set /{/^set /d;s/^# \{0,1\}//;p;}' "${BASH_SOURCE[0]}"
    exit 0
    ;;
  --uninstall)
    rm -f "$BINARY" "$ENTRY" "$ICON"
    rm -f "$NOTICES/emoji-unicode.txt" "$NOTICES/emoji-aliases.txt"
    # Of an installation that was cut off.
    rm -f "$BINARY.new" "$ENTRY.new" "$ICON.new" "$NOTICES/emoji-unicode.txt.new" "$NOTICES/emoji-aliases.txt.new"
    # Only if they are empty. The other folders are ordinary ones that programs share.
    rmdir "$NOTICES" "$DEST/share/licenses" 2>/dev/null || true
    refresh
    # What refresh makes is of no use without any launcher entry.
    # Entries may also be in folders below it, where Wine puts its own.
    if [[ -z "$(find "$DEST/share/applications" -name '*.desktop' -print -quit 2>/dev/null)" ]]; then
      rm -f "$DEST/share/applications/mimeinfo.cache"
    fi
    echo "Removed rizzy-deck from $DEST. Settings and content are still there."
    exit 0
    ;;
  -*)
    echo "error: unknown option $1; see --help" >&2
    exit 2
    ;;
esac

BUILT="${1:-${CARGO_TARGET_DIR:-$ROOT/target}/release/rizzy-deck}"
if [[ ! -f "$BUILT" || ! -x "$BUILT" ]]; then
  echo "error: there is no program at $BUILT" >&2
  echo "Build it with: cargo build --release -p rizzy-deck" >&2
  exit 1
fi

# With the whole path, since a desktop does not always have ~/.local/bin in its PATH.
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
sed "s|^Exec=rizzy-deck|Exec=\"$PREFIX/bin/rizzy-deck\"|" "$HERE/rizzy-deck.desktop" >"$WORK/entry"

echo "Files:"
put 755 "$BUILT" "$BINARY"
put 644 "$WORK/entry" "$ENTRY"
put 644 "$ROOT/packaging/rizzy-deck.svg" "$ICON"
put 644 "$ROOT/crates/deck-emoji/data/LICENSE-UNICODE.txt" "$NOTICES/emoji-unicode.txt"
put 644 "$ROOT/crates/deck-emoji/data/LICENSE-ALIASES.txt" "$NOTICES/emoji-aliases.txt"
if [[ "$CHANGED" == yes ]]; then
  refresh
  echo "Installed."
else
  echo "This build was already installed; nothing was changed."
fi
