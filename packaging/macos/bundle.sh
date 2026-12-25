#!/usr/bin/env bash
# Puts a built rizzy-deck into an application bundle. Run it on a Mac.
#
#   packaging/macos/bundle.sh [binary] [output folder]
#
# Not run on macOS yet. SIGN_IDENTITY names the certificate to sign with; without it the bundle is
# signed for this Mac only ("ad hoc"). macOS keeps permissions such as Accessibility per signature,
# so with an ad hoc one it asks again after every build.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
BUILT="${1:-${CARGO_TARGET_DIR:-$ROOT/target}/release/rizzy-deck}"
OUT="${2:-$(dirname "$BUILT")}"
APP="$OUT/rizzy-deck.app"

if [[ ! -x "$BUILT" ]]; then
  echo "error: there is no program at $BUILT" >&2
  echo "Build it with: cargo build --release -p rizzy-deck" >&2
  exit 1
fi

VERSION="$(sed -n 's/^version = "\(.*\)"$/\1/p' "$ROOT/Cargo.toml" | head -n 1)"

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
install -m 755 "$BUILT" "$APP/Contents/MacOS/rizzy-deck"
sed "s/@VERSION@/$VERSION/" "$HERE/Info.plist" >"$APP/Contents/Info.plist"

# The icon needs a program that draws SVG. The bundle works without one.
if command -v rsvg-convert >/dev/null && command -v iconutil >/dev/null; then
  ICONS="$(mktemp -d)/rizzy-deck.iconset"
  mkdir -p "$ICONS"
  for size in 16 32 128 256 512; do
    rsvg-convert -w $size -h $size "$ROOT/packaging/rizzy-deck.svg" -o "$ICONS/icon_${size}x${size}.png"
    double=$((size * 2))
    rsvg-convert -w $double -h $double "$ROOT/packaging/rizzy-deck.svg" -o "$ICONS/icon_${size}x${size}@2x.png"
  done
  iconutil -c icns "$ICONS" -o "$APP/Contents/Resources/rizzy-deck.icns"
  plutil -insert CFBundleIconFile -string rizzy-deck "$APP/Contents/Info.plist"
  rm -rf "$(dirname "$ICONS")"
else
  echo "note: no icon, because rsvg-convert (brew install librsvg) was not found"
fi

if [[ -n "${SIGN_IDENTITY:-}" ]]; then
  codesign --force --options runtime --entitlements "$HERE/entitlements.plist" --sign "$SIGN_IDENTITY" "$APP"
else
  codesign --force --sign - "$APP"
fi
echo "Built $APP"
