#!/usr/bin/env bash
# Packs a built rizzy-deck for Linux with its launcher entry, icon and install script.
#
#   scripts/build-tarball.sh BINARY FILE.tar.gz
#
# Everything is in one folder, named like the file. The notices of others are taken from the folder "licenses"
# beside BINARY, which scripts/make-notices.py writes.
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
LICENSES="$(dirname "$1")/licenses"
[[ -f "$LICENSES/third-party.txt" ]] || {
  echo "error: there are no notices in $LICENSES. Make them with: scripts/make-notices.py $LICENSES" >&2
  exit 1
}
LOCK="$(sha256sum <"$ROOT/Cargo.lock")"
grep -qF "Cargo.lock: ${LOCK%% *}" "$LICENSES/third-party.txt" || {
  echo "error: the notices in $LICENSES are not of this Cargo.lock. Make them again with: scripts/make-notices.py $LICENSES" >&2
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
install -d "$FOLDER/licenses"
install -m644 "$LICENSES"/* "$FOLDER/licenses"

mkdir -p "$(dirname "$2")"
tar --create --gzip --file "$2" --directory "$WORK" --owner=0 --group=0 --sort=name "$NAME"
echo "$2"
