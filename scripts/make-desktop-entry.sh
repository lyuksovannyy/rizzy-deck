#!/usr/bin/env bash
# Makes the launcher entry of Rizzy Deck for the program that is already there, and nothing else:
# no packages, no build, no copy of the program. For all of that there is scripts/setup.sh.
#
# The entry lists the program under "Open with" for pictures, videos and sounds, and makes it the default for none of
# them. Where nobody has chosen a program for a type, many desktops take the first that offers itself, and then this
# script says how to keep the one from before.
#
# The program is looked for in this order:
#   1. --binary FILE
#   2. the folder of this script
#   3. the folder you are in
#   4. the build output: $CARGO_TARGET_DIR, the target-dir of .cargo/config.toml, then target/
#      (in each: release before debug)
set -euo pipefail
unset CDPATH

NAME=rizzy-deck
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DATA="${XDG_DATA_HOME:-$HOME/.local/share}"
ENTRY="$DATA/applications/$NAME.desktop"
ICON="$DATA/icons/hicolor/scalable/apps/$NAME.svg"

BINARY=""
DRY=0
REMOVE=0

usage() {
  cat <<EOF
Usage: $(basename "$0") [--binary FILE] [--dry-run] [--remove]

Writes $ENTRY for the program that is already built,
and puts the icon beside it if this script finds one.

  --binary FILE  the program to start; without it, it is looked for in the folder of
                 this script, the folder you are in, and the build output
  --dry-run      print what would be written, write nothing
  --remove       take the entry and the icon away again
  -h, --help     this text
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --binary)
      [[ $# -ge 2 && -n "$2" ]] || { echo "error: --binary needs a file" >&2; exit 2; }
      BINARY="$2"; shift 2 ;;
    --dry-run) DRY=1; shift ;;
    --remove) REMOVE=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) echo "error: unknown option $1; see --help" >&2; exit 2 ;;
  esac
done

refresh() {
  if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$DATA/applications" 2>/dev/null || true
  fi
}

# The next two are those of packaging/linux/install.sh.
# What opens the usual files now, a line for each: type, launcher entry. Only asks.
openers() {
  local type
  command -v xdg-mime >/dev/null || return 0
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

if [[ $REMOVE -eq 1 ]]; then
  for file in "$ENTRY" "$ICON"; do
    [[ -e "$file" ]] || continue
    echo "remove $file"
    [[ $DRY -eq 1 ]] || rm -f "$file"
  done
  [[ $DRY -eq 1 ]] || refresh
  exit 0
fi

# The first of the given folders that has the program.
found_in() {
  local folder
  for folder in "$@"; do
    if [[ -n "$folder" && -f "$folder/$NAME" && -x "$folder/$NAME" ]]; then
      printf '%s\n' "$folder/$NAME"
      return 0
    fi
  done
  return 1
}

# The target-dir that a .cargo/config.toml in or above a folder names, if any.
configured_target() {
  local folder="$1" file value
  while :; do
    file="$folder/.cargo/config.toml"
    if [[ -f "$file" ]]; then
      value="$(sed -n 's/^[[:space:]]*target-dir[[:space:]]*=[[:space:]]*"\(.*\)"[[:space:]]*$/\1/p' "$file" | head -n 1)"
      if [[ -n "$value" ]]; then
        case "$value" in /*) ;; *) value="$folder/$value" ;; esac
        printf '%s\n' "$value"
        return 0
      fi
    fi
    [[ "$folder" == "/" || -z "$folder" ]] && return 1
    folder="$(dirname "$folder")"
  done
}

if [[ -n "$BINARY" ]]; then
  case "$BINARY" in /*) ;; *) BINARY="$PWD/$BINARY" ;; esac
  [[ -f "$BINARY" ]] || { echo "error: there is no file $BINARY" >&2; exit 2; }
  [[ -x "$BINARY" ]] || { echo "error: $BINARY is not executable" >&2; exit 2; }
else
  targets=()
  [[ -n "${CARGO_TARGET_DIR:-}" ]] && targets+=("$CARGO_TARGET_DIR")
  for start in "$PWD" "$HERE"; do
    if dir="$(configured_target "$start")"; then targets+=("$dir"); fi
  done
  targets+=("$PWD/target" "$HERE/target" "$HERE/../target")
  places=("$HERE" "$PWD")
  for dir in "${targets[@]}"; do places+=("$dir/release" "$dir/debug"); done
  if ! BINARY="$(found_in "${places[@]}")"; then
    {
      echo "error: no program called $NAME was found. Looked in:"
      printf '  %s\n' "${places[@]}"
      echo "Build it with: cargo build --release -p $NAME   or name it with --binary FILE"
    } >&2
    exit 1
  fi
fi
# Without "..", so that the entry reads well.
BINARY="$(cd "$(dirname -- "$BINARY")" && pwd)/$(basename -- "$BINARY")"

# A path in Exec is quoted, with these characters escaped inside the quotes, and the backslashes of that
# escaped once more, as deck_core::executables::command_for_desktop_entry does it.
# GLib refuses an entry with a percent sign in its first word, so then another program comes first.
exec_path="$(printf '%s' "$BINARY" | sed -e 's/\\/\\\\\\\\/g' -e 's/["`$]/\\\\&/g' -e 's/%/%%/g')"
exec_path="\"$exec_path\""
[[ "$BINARY" != *%* ]] || exec_path="nice -n 0 $exec_path"

icon_from=""
for file in "$HERE/$NAME.svg" "$HERE/../packaging/$NAME.svg" "$(dirname "$BINARY")/$NAME.svg"; do
  if [[ -f "$file" ]]; then icon_from="$file"; break; fi
done

entry="[Desktop Entry]
Type=Application
Name=Rizzy Deck
GenericName=Desktop Deck
Comment=Command palette, macros, soundboard, mixer and recorder
Exec=$exec_path %F
Icon=$NAME
Terminal=false
Categories=Utility;
Keywords=palette;launcher;macro;soundboard;mixer;recorder;shortcut;viewer;
StartupNotify=true
StartupWMClass=$NAME
MimeType=image/png;image/apng;image/vnd.mozilla.apng;image/jpeg;image/webp;image/gif;image/bmp;image/x-bmp;image/x-ms-bmp;image/tiff;image/svg+xml;image/heic;image/heif;image/avif;image/jxl;video/mp4;video/x-m4v;video/3gpp;video/quicktime;video/x-matroska;video/matroska;video/webm;video/x-msvideo;video/vnd.avi;video/avi;video/mp2t;video/mpeg;video/ogg;video/x-theora+ogg;video/x-ms-wmv;video/x-flv;audio/mpeg;audio/mp3;audio/x-wav;audio/wav;audio/vnd.wave;audio/flac;audio/x-flac;audio/ogg;audio/x-vorbis+ogg;audio/x-flac+ogg;audio/x-speex+ogg;audio/opus;audio/x-opus+ogg;audio/mp4;audio/x-m4a;audio/x-m4b;audio/aac;audio/x-aiff;audio/aiff;audio/x-ms-wma;
Actions=palette;settings;quit;

[Desktop Action palette]
Name=Open the Palette
Exec=$exec_path toggle-palette

[Desktop Action settings]
Name=Open Settings
Exec=$exec_path settings

[Desktop Action quit]
Name=Quit
Exec=$exec_path quit"

echo "program: $BINARY"
echo "entry:   $ENTRY"
if [[ -n "$icon_from" ]]; then
  echo "icon:    $ICON"
else
  echo "icon:    none found beside the script or the program; the entry gets the desktop's default"
fi

if [[ $DRY -eq 1 ]]; then
  echo
  printf '%s\n' "$entry"
  exit 0
fi

OPENERS="$(openers)"
mkdir -p "$(dirname "$ENTRY")"
printf '%s\n' "$entry" >"$ENTRY.new"
mv -f "$ENTRY.new" "$ENTRY"
if [[ -n "$icon_from" ]]; then
  mkdir -p "$(dirname "$ICON")"
  cp -f "$icon_from" "$ICON.new"
  mv -f "$ICON.new" "$ICON"
fi
refresh
tell_changes "$OPENERS"
echo "Done. Take it away again with: $(basename "$0") --remove"
