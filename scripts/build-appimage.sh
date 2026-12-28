#!/usr/bin/env bash
# Packs a built rizzy-deck as an AppImage: one file that runs on most distributions.
#
#   scripts/build-appimage.sh [--output FILE] [BINARY]
#   scripts/build-appimage.sh --dry-run [BINARY]     only check the recipe, and say what would be done
#
# BINARY is $CARGO_TARGET_DIR/release/rizzy-deck by default, and FILE is
# rizzy-deck-<version>-linux-x86_64.AppImage beside it.
#
# The recipe is in packaging/linux/appimage: which libraries are packed and which come from the computer,
# with the reasons, and the tools with their checksums. The tools are downloaded once, into
# ~/.cache/rizzy-deck/appimage-tools (or $APPIMAGE_TOOLS).
#
# It runs on distributions with the glibc of this computer or a newer one, and packs the libraries of
# this computer. For one to give away, build and pack on an old distribution, as
# .github/workflows/build.yml does. The notices of others are taken from the folder "licenses" beside BINARY,
# which scripts/make-notices.py writes. ffmpeg is not packed: the program finds the one of the computer.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
RECIPE="$ROOT/packaging/linux/appimage"
TOOLS="${APPIMAGE_TOOLS:-${XDG_CACHE_HOME:-$HOME/.cache}/rizzy-deck/appimage-tools}"

fail() {
  echo "error: $*" >&2
  exit 1
}

usage() {
  sed -n '2,/^set -/{/^#/s/^# \{0,1\}//p}' "${BASH_SOURCE[0]}"
}

DRY=""
OUTPUT=""
BINARY=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    -h | --help)
      usage
      exit
      ;;
    --dry-run) DRY=1 ;;
    --output)
      [[ $# -ge 2 ]] || fail "--output needs a file"
      OUTPUT="$2"
      shift
      ;;
    -*) fail "unknown option $1; see --help" ;;
    *)
      [[ -z "$BINARY" ]] || fail "more than one program: $BINARY and $1"
      BINARY="$1"
      ;;
  esac
  shift
done

# The lines of a recipe without comments and empty ones.
recipe() {
  sed -e 's/#.*//' -e '/^[[:space:]]*$/d' "$RECIPE/$1"
}

[[ "$(uname -m)" == x86_64 ]] || fail "the tools are only listed for x86_64"
VERSION="$(sed -n 's/^version = "\(.*\)"$/\1/p' "$ROOT/Cargo.toml" | head -n 1)"
[[ -n "$VERSION" ]] || fail "Cargo.toml has no version"
BINARY="${BINARY:-${CARGO_TARGET_DIR:-$ROOT/target}/release/rizzy-deck}"
OUTPUT="${OUTPUT:-$(dirname "$BINARY")/rizzy-deck-$VERSION-linux-x86_64.AppImage}"

mapfile -t BUNDLED < <(recipe libraries.txt | awk '$1 == "bundle" { print $2 }' | sort)
mapfile -t HOST < <(recipe libraries.txt | awk '$1 == "host" { print $2 }' | sort)
[[ "$(recipe libraries.txt | awk '!/^(bundle|host) [^ ]+$/')" == "" ]] ||
  fail "libraries.txt has a line that is neither bundle nor host with one library"
for name in linuxdeploy appimagetool runtime; do
  grep -Eq "^$name [0-9a-f]{64} https://" <<<"$(recipe tools.txt)" || fail "tools.txt has no $name"
done

if [[ -n "$DRY" ]]; then
  echo "Program:  $BINARY$([[ -x "$BINARY" ]] || echo " (not built)")"
  echo "Output:   $OUTPUT"
  echo "Packed:   ${BUNDLED[*]}"
  echo "Not packed, if linked: ${HOST[*]}"
  echo "Tools in $TOOLS:"
  recipe tools.txt | awk '{ print "  " $1 " " $3 }'
  exit
fi

[[ -x "$BINARY" ]] || fail "there is no program at $BINARY. Build it with: cargo build --release -p rizzy-deck"
LICENSES="$(dirname "$BINARY")/licenses"
[[ -f "$LICENSES/third-party.txt" ]] ||
  fail "there are no notices in $LICENSES. Make them with: scripts/make-notices.py $LICENSES"
for program in curl file readelf sha256sum; do
  command -v "$program" >/dev/null || fail "$program is missing"
done
LOCK="$(sha256sum <"$ROOT/Cargo.lock")"
grep -qF "Cargo.lock: ${LOCK%% *}" "$LICENSES/third-party.txt" ||
  fail "the notices in $LICENSES are not of this Cargo.lock. Make them again with: scripts/make-notices.py $LICENSES"

# Prints the path of a tool, after downloading it if need be. Checked every time.
tool() {
  local name="$1" sum url path
  read -r _ sum url < <(recipe tools.txt | grep "^$name ")
  path="$TOOLS/$name-${sum:0:12}"
  if [[ ! -f "$path" ]]; then
    mkdir -p "$TOOLS"
    curl --fail --silent --show-error --location --retry 3 --output "$path.part" "$url" >&2
    mv "$path.part" "$path"
  fi
  if ! echo "$sum  $path" | sha256sum --check --status; then
    rm -f "$path"
    fail "$url does not have the checksum of tools.txt"
  fi
  chmod +x "$path"
  echo "$path"
}

LINUXDEPLOY="$(tool linuxdeploy)"
APPIMAGETOOL="$(tool appimagetool)"
RUNTIME="$(tool runtime)"

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
APPDIR="$WORK/AppDir"

# Both tools are AppImages. This lets them run where FUSE is missing, as in containers.
export APPIMAGE_EXTRACT_AND_RUN=1
export ARCH=x86_64
# The strip in linuxdeploy does not know the sections of newer linkers. A release build is stripped.
export NO_STRIP=1

EXCLUDES=()
for library in "${HOST[@]}"; do
  EXCLUDES+=("--exclude-library=$library")
done
# Sets the paths of the libraries in the files themselves. Without LD_LIBRARY_PATH, the programs that
# rizzy-deck starts, such as ffmpeg and browsers, get the libraries of the computer.
"$LINUXDEPLOY" --appdir "$APPDIR" \
  --executable "$BINARY" \
  --desktop-file "$ROOT/packaging/linux/rizzy-deck.desktop" \
  --icon-file "$ROOT/packaging/rizzy-deck.svg" \
  "${EXCLUDES[@]}"

# The notices of others, and those of what only an AppImage has: the packed libraries and its start.
NOTICES="$APPDIR/usr/share/licenses/rizzy-deck"
install -d "$NOTICES"
install -m644 "$LICENSES"/* "$NOTICES"
for file in "$ROOT"/packaging/licenses/appimage/*.txt; do
  install -m644 "$file" "$NOTICES/appimage-$(basename "$file")"
done
install -m644 "$ROOT/packaging/licenses/texts/LGPL-2.1.txt" "$NOTICES/appimage-lgpl-2.1.txt"

# What is packed has to be what the recipe says, no more and no less.
packed="$(cd "$APPDIR/usr/lib" && find . -name '*.so*' -printf '%f\n' | sort)"
[[ "$packed" == "$(printf '%s\n' "${BUNDLED[@]}")" ]] ||
  fail "packed are: ${packed//$'\n'/ }. libraries.txt says: ${BUNDLED[*]}"
while read -r library; do
  grep -Fxq "$library" <<<"$(printf '%s\n' "${BUNDLED[@]}" "${HOST[@]}")" ||
    fail "$library is needed and not in libraries.txt"
done < <(readelf -d "$APPDIR/usr/bin/rizzy-deck" "$APPDIR"/usr/lib/*.so* |
  sed -n 's/.*(NEEDED).*\[\(.*\)\]/\1/p' | sort -u)

mkdir -p "$(dirname "$OUTPUT")"
VERSION="$VERSION" "$APPIMAGETOOL" --no-appstream --runtime-file "$RUNTIME" "$APPDIR" "$OUTPUT"
chmod +x "$OUTPUT"

echo
echo "$OUTPUT"
echo "Without FUSE, start it with --appimage-extract-and-run or APPIMAGE_EXTRACT_AND_RUN=1."
