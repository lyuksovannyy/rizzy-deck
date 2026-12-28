#!/usr/bin/env bash
# Installs a built rizzy-deck with its launcher entry and icon. scripts/setup.sh does this, too, after
# it built the program.
#
#   packaging/linux/install.sh [binary]       install into $PREFIX (default: ~/.local)
#   packaging/linux/install.sh --uninstall    remove what this script installed
#
# The same script is in the downloaded archive, beside the program: ./install.sh
#
# The launcher entry lists the program under "Open with" for pictures, videos and sounds. It is not made the default
# for any of them; that is a button in the settings of the program. Where nobody has chosen a program for a type,
# many desktops take the first that offers itself, and then this script says how to keep the one from before.
#
# Files that are already as they should be are left alone. DESTDIR is put before every path, for
# building a package. Settings and content of the user are never touched.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
if [[ -f "$HERE/rizzy-deck.svg" ]]; then
  # Unpacked from the archive that scripts/build-tarball.sh makes: everything is beside this script.
  PROGRAM="$HERE/rizzy-deck"
  PICTURE="$HERE/rizzy-deck.svg"
  ROOT=""
else
  ROOT="$(cd "$HERE/../.." && pwd)"
  PROGRAM="${CARGO_TARGET_DIR:-$ROOT/target}/release/rizzy-deck"
  PICTURE="$ROOT/packaging/rizzy-deck.svg"
fi
PREFIX="${PREFIX:-$HOME/.local}"
DEST="${DESTDIR:-}$PREFIX"

BINARY="$DEST/bin/rizzy-deck"
ENTRY="$DEST/share/applications/rizzy-deck.desktop"
ICON="$DEST/share/icons/hicolor/scalable/apps/rizzy-deck.svg"

# The notices of others. They are in the folder "licenses" beside the program.
NOTICES="$DEST/share/licenses/rizzy-deck"

refresh() {
  # Not needed to work, but a running desktop may see the change sooner.
  if [[ -z "${DESTDIR:-}" ]] && command -v update-desktop-database >/dev/null; then
    update-desktop-database "$DEST/share/applications" 2>/dev/null || true
  fi
}

# What opens the usual files now, a line for each: type, launcher entry. Only asks.
openers() {
  local type
  [[ -z "${DESTDIR:-}" ]] && command -v xdg-mime >/dev/null || return 0
  for type in image/png image/jpeg image/gif image/webp image/svg+xml video/mp4 video/x-matroska video/webm \
    audio/mpeg audio/flac audio/ogg audio/x-wav; do
    printf '%s %s\n' "$type" "$(xdg-mime query default "$type" 2>/dev/null || true)"
  done
}

# Names the programs that opened files before and no longer do, and how to choose them.
tell_changes() { # what openers said before
  local type old now taken=""
  now="$(openers)"
  while read -r type old; do
    if [[ -n "$old" && "$old" != rizzy-deck.desktop ]] && grep -qxF "$type rizzy-deck.desktop" <<<"$now"; then
      taken+="  xdg-mime default $old $type"$'\n'
    fi
  done <<<"$1"
  if [[ -n "$taken" ]]; then
    echo "note: for some files no default program was chosen, and your desktop now takes Rizzy Deck for them. To"
    echo "choose the programs from before:"
    printf '%s' "$taken"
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
    rm -f "$NOTICES"/*.txt "$NOTICES"/*.html "$NOTICES"/*.new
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

OPENERS="$(openers)"
echo "Files:"
put 755 "$BUILT" "$BINARY"
put 644 "$WORK/entry" "$ENTRY"
put 644 "$PICTURE" "$ICON"
LICENSES="$(dirname "$BUILT")/licenses"
if [[ -f "$LICENSES/third-party.txt" ]]; then
  for file in "$LICENSES"/*; do
    put 644 "$file" "$NOTICES/$(basename "$file")"
  done
  # In a checkout, the program may be newer than its notices. That one was unpacked from elsewhere is possible, too.
  if [[ -n "$ROOT" ]] && command -v sha256sum >/dev/null; then
    LOCK="$(sha256sum <"$ROOT/Cargo.lock")"
    grep -qF "Cargo.lock: ${LOCK%% *}" "$LICENSES/third-party.txt" || {
      echo "note: the notices in $LICENSES are not of the Cargo.lock here. If you built the program from" >&2
      echo "it, make them again with scripts/make-notices.py before you pass the program on to others." >&2
    }
  fi
else
  # Of a program that was built or copied by hand. Those of an older one would be wrong. What this project
  # has of its own can still come along.
  rm -f "$NOTICES/third-party.txt" "$NOTICES/rust-standard-library.html"
  if [[ -n "$ROOT" ]]; then
    while read -r name file; do
      [[ -z "$name" || "$name" == "#"* ]] || put 644 "$ROOT/$file" "$NOTICES/$name"
    done <"$ROOT/packaging/licenses/files.txt"
  fi
  echo "note: the notices about the software in the program are not in $LICENSES." >&2
  echo "An AppImage has them inside. For a program that you built, scripts/make-notices.py makes them; without" >&2
  echo "them, do not pass it on to others." >&2
fi
if [[ "$CHANGED" == yes ]]; then
  refresh
  echo "Installed."
  tell_changes "$OPENERS"
else
  echo "This build was already installed; nothing was changed."
fi
