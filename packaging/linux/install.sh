#!/usr/bin/env bash
# Installs a built rizzy-deck with its launcher entry and icon. scripts/setup.sh does this, too, after
# it built the program.
#
#   packaging/linux/install.sh [binary]       install into $PREFIX (default: ~/.local)
#   packaging/linux/install.sh --uninstall    remove what this script installed
#
# The same script is in the downloaded archive, beside the program: ./install.sh
#
# Files that are already as they should be are left alone. DESTDIR is put before every path, for
# building a package. Settings and content of the user are never touched.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
if [[ -f "$HERE/rizzy-deck.svg" ]]; then
  # Unpacked from the archive that scripts/build-tarball.sh makes: everything is beside this script.
  PROGRAM="$HERE/rizzy-deck"
  PICTURE="$HERE/rizzy-deck.svg"
  license() { echo "$HERE/licenses/$2"; } # crate, file
else
  ROOT="$(cd "$HERE/../.." && pwd)"
  PROGRAM="${CARGO_TARGET_DIR:-$ROOT/target}/release/rizzy-deck"
  PICTURE="$ROOT/packaging/rizzy-deck.svg"
  license() { echo "$ROOT/crates/$1/data/$2"; }
fi
PREFIX="${PREFIX:-$HOME/.local}"
DEST="${DESTDIR:-}$PREFIX"

BINARY="$DEST/bin/rizzy-deck"
ENTRY="$DEST/share/applications/rizzy-deck.desktop"
ICON="$DEST/share/icons/hicolor/scalable/apps/rizzy-deck.svg"

# The names and aliases in the emoji picker, and what recognizes texts typed in the wrong keyboard layout,
# are under these, which ask to come along.
NOTICES="$DEST/share/licenses/rizzy-deck"
NOTICE_NAMES=(emoji-unicode.txt emoji-aliases.txt layout-tatoeba.txt layout-xkb.txt)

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
    # Of an installation that was cut off.
    rm -f "$BINARY.new" "$ENTRY.new" "$ICON.new"
    for name in "${NOTICE_NAMES[@]}"; do
      rm -f "$NOTICES/$name" "$NOTICES/$name.new"
    done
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

BUILT="${1:-$PROGRAM}"
if [[ ! -f "$BUILT" || ! -x "$BUILT" ]]; then
  echo "error: there is no program at $BUILT" >&2
  echo "Build it with: cargo build --release -p rizzy-deck" >&2
  exit 1
fi

# With the whole path, since a desktop does not always have ~/.local/bin in its PATH.
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
# As deck_core::executables::command_for_desktop_entry does it: GLib refuses an entry with a percent sign
# in its first word, so then another program comes first.
QUOTED="$(printf '%s' "$PREFIX/bin/rizzy-deck" | sed -e 's/\\/\\\\\\\\/g' -e 's/["`$]/\\\\&/g' -e 's/%/%%/g')"
COMMAND="\"$QUOTED\""
[[ "$PREFIX" != *%* ]] || COMMAND="nice -n 0 $COMMAND"
while IFS= read -r line; do
  case "$line" in
    Exec=rizzy-deck*) line="Exec=$COMMAND${line#Exec=rizzy-deck}" ;;
  esac
  printf '%s\n' "$line"
done <"$HERE/rizzy-deck.desktop" >"$WORK/entry"

echo "Files:"
put 755 "$BUILT" "$BINARY"
put 644 "$WORK/entry" "$ENTRY"
put 644 "$PICTURE" "$ICON"
put 644 "$(license deck-emoji LICENSE-UNICODE.txt)" "$NOTICES/emoji-unicode.txt"
put 644 "$(license deck-emoji LICENSE-ALIASES.txt)" "$NOTICES/emoji-aliases.txt"
put 644 "$(license deck-layout LICENSE-TATOEBA.txt)" "$NOTICES/layout-tatoeba.txt"
put 644 "$(license deck-layout LICENSE-XKB.txt)" "$NOTICES/layout-xkb.txt"
if [[ "$CHANGED" == yes ]]; then
  refresh
  echo "Installed."
else
  echo "This build was already installed; nothing was changed."
fi
