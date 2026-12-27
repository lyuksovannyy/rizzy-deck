#!/usr/bin/env bash
# Packs a built rizzy-deck for Linux with its launcher entry, icon and install script.
#
#   scripts/build-tarball.sh BINARY FILE.tar.gz
#
# Everything is in one folder, named like the file.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
[[ $# -eq 2 && "$2" == *.tar.gz ]] || {
  echo "usage: scripts/build-tarball.sh BINARY FILE.tar.gz" >&2
  exit 2
}
[[ -x "$1" ]] || {
  echo "error: there is no program at $1" >&2
  exit 1
}

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
NAME="$(basename "$2" .tar.gz)"
FOLDER="$WORK/$NAME"
install -Dm755 "$1" "$FOLDER/rizzy-deck"
install -Dm755 "$ROOT/packaging/linux/install.sh" "$FOLDER/install.sh"
install -Dm644 "$ROOT/packaging/linux/README.txt" "$FOLDER/README.txt"
install -Dm644 "$ROOT/packaging/linux/rizzy-deck.desktop" "$FOLDER/rizzy-deck.desktop"
install -Dm644 "$ROOT/packaging/rizzy-deck.svg" "$FOLDER/rizzy-deck.svg"
install -Dm644 "$ROOT/LICENSE" "$FOLDER/LICENSE"
for file in "$ROOT"/crates/deck-emoji/data/LICENSE-{UNICODE,ALIASES}.txt \
  "$ROOT"/crates/deck-layout/data/LICENSE-{TATOEBA,XKB}.txt; do
  install -Dm644 "$file" "$FOLDER/licenses/$(basename "$file")"
done

mkdir -p "$(dirname "$2")"
tar --create --gzip --file "$2" --directory "$WORK" --owner=0 --group=0 --sort=name "$NAME"
echo "$2"
