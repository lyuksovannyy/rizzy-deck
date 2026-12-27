#!/usr/bin/env bash
# Builds "Rizzy Deck.app" on a Mac. .github/workflows/build.yml runs it, without a certificate.
#
#   scripts/bundle-macos.sh                 build, pack and sign
#   scripts/bundle-macos.sh --debug         the same with a debug build
#   scripts/bundle-macos.sh --check         only check the files in packaging/macos (any system)
#
# scripts/setup.sh does this with everything before and after it, too.
#
# The result is in $CARGO_TARGET_DIR/bundle. Move it into Applications before you give it any
# permission: macOS remembers permissions by signature and place.
#
# Environment:
#   TARGET             aarch64-apple-darwin or x86_64-apple-darwin. This Mac's by default.
#   SIGN_IDENTITY      A certificate, such as "Developer ID Application: Name (TEAM)" or "Apple
#                      Development: ...". Without one the signature is "ad hoc": the app runs on this
#                      Mac, but every new build is a stranger to macOS, and the user has to allow the
#                      microphone, the screen, Accessibility and the rest again. A free certificate
#                      from Xcode, or a self-signed one from Keychain Access, avoids that.
#   CAMERA_PROFILE     A provisioning profile with the System Extension entitlement for
#                      dev.rizzy.deck. Adds our own virtual camera. Needs SIGN_IDENTITY and TEAM.
#   CAMERA_EXTENSION_PROFILE  The profile for dev.rizzy.deck.camera, if your account needs one.
#   TEAM               The ten characters of your Apple developer team.
#   NOTARY_PROFILE     The name of credentials that "xcrun notarytool store-credentials" stored. Sends
#                      the app to Apple, so that it starts on other Macs without a warning.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PACKAGING="$ROOT/packaging/macos"
EXTENSION_ID=dev.rizzy.deck.camera

fail() {
  echo "error: $*" >&2
  exit 1
}

# The text after a key of a property list, as the system's own tools are only on a Mac.
value() {
  sed -n "/<key>$2<\/key>/{n;s/.*<string>\(.*\)<\/string>.*/\1/p;}" "$1"
}

check() {
  local file name
  for name in Info Bare Camera entitlements entitlements-camera Camera.entitlements; do
    file="$PACKAGING/$name.plist"
    [[ -s "$file" ]] || fail "$file is missing"
    if command -v plutil >/dev/null; then
      plutil -lint "$file" >/dev/null || fail "$file is not a property list"
    elif command -v python3 >/dev/null; then
      python3 -c 'import plistlib, sys; plistlib.load(open(sys.argv[1], "rb"))' "$file" ||
        fail "$file is not a property list"
    fi
  done
  [[ "$(head -c 4 "$PACKAGING/AppIcon.icns")" == icns ]] || fail "AppIcon.icns is not an icon"
}

check
if [[ "${1:-}" == --check ]]; then
  echo "packaging/macos is complete"
  exit
fi
PROFILE=release
if [[ "${1:-}" == --debug ]]; then
  PROFILE=debug
  shift
fi
[[ $# -eq 0 ]] || fail "unknown option $1"

[[ "$(uname -s)" == Darwin ]] || fail "an app can only be linked and signed on a Mac"
xcrun --find clang >/dev/null 2>&1 ||
  fail "the compiler of Apple is missing; run: xcode-select --install"
# GPUI Kit turns on "runtime_shaders", which compiles the shaders when the program starts, so the
# command line tools should do. Not tried on a Mac yet.
xcrun --find metal >/dev/null 2>&1 ||
  echo "note: there is no Metal compiler, which this build should not need. If it fails at shaders," \
    "install Xcode and run: xcodebuild -downloadComponent MetalToolchain" >&2
[[ -z "${DOCS_RS:-}" ]] || fail "DOCS_RS is set, which puts empty shaders into the program"

# Under Rosetta "uname -m" names the wrong processor.
HOST=x86_64-apple-darwin
[[ "$(sysctl -n hw.optional.arm64 2>/dev/null || true)" != 1 ]] || HOST=aarch64-apple-darwin
TARGET="${TARGET:-$HOST}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/rizzy-deck/target}"
[[ ! -d "$CARGO_TARGET_DIR/stand-ins" ]] ||
  fail "$CARGO_TARGET_DIR belongs to scripts/check-macos.sh and holds empty libraries"
# Also what the C parts of the dependencies are compiled for.
MACOSX_DEPLOYMENT_TARGET="$(value "$PACKAGING/Info.plist" LSMinimumSystemVersion)"
export MACOSX_DEPLOYMENT_TARGET
[[ -n "$MACOSX_DEPLOYMENT_TARGET" ]] || fail "Info.plist has no LSMinimumSystemVersion"

IDENTITY="${SIGN_IDENTITY:--}"
if [[ -n "${CAMERA_PROFILE:-}" ]]; then
  [[ "$IDENTITY" != - ]] || fail "the camera extension needs SIGN_IDENTITY"
  [[ "${TEAM:-}" =~ ^[A-Z0-9]{10}$ ]] || fail "the camera extension needs TEAM, ten characters"
  [[ -f "$CAMERA_PROFILE" ]] || fail "there is no file $CAMERA_PROFILE"
fi

build() {
  if [[ "$PROFILE" == release ]]; then set -- --release "$@"; fi
  cargo build --locked --target "$TARGET" "$@"
}

cd "$ROOT"
build -p rizzy-deck --bin rizzy-deck
BUILT="$CARGO_TARGET_DIR/$TARGET/$PROFILE"

APP="$CARGO_TARGET_DIR/bundle/Rizzy Deck.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$PACKAGING/Info.plist" "$APP/Contents/Info.plist"
cp "$PACKAGING/AppIcon.icns" "$APP/Contents/Resources/AppIcon.icns"
# The names and aliases in the emoji picker, and what recognizes texts typed in the wrong keyboard layout,
# are under these, which ask to come along.
mkdir -p "$APP/Contents/Resources/licenses"
cp "$ROOT/LICENSE" "$APP/Contents/Resources/licenses/rizzy-deck.txt"
cp "$ROOT/crates/deck-emoji/data/LICENSE-UNICODE.txt" "$APP/Contents/Resources/licenses/emoji-unicode.txt"
cp "$ROOT/crates/deck-emoji/data/LICENSE-ALIASES.txt" "$APP/Contents/Resources/licenses/emoji-aliases.txt"
cp "$ROOT/crates/deck-layout/data/LICENSE-TATOEBA.txt" "$APP/Contents/Resources/licenses/layout-tatoeba.txt"
cp "$ROOT/crates/deck-layout/data/LICENSE-XKB.txt" "$APP/Contents/Resources/licenses/layout-xkb.txt"
cp "$BUILT/rizzy-deck" "$APP/Contents/MacOS/rizzy-deck"

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

sign() { # entitlements, what
  local options=(--force --options runtime --entitlements "$1" --sign "$IDENTITY")
  # Apple's time stamp is needed to notarize, and only comes for real certificates.
  [[ "$IDENTITY" == "Developer ID"* ]] && options+=(--timestamp)
  codesign "${options[@]}" "$2"
}

RIGHTS="$PACKAGING/entitlements.plist"
if [[ -n "${CAMERA_PROFILE:-}" ]]; then
  build -p deck-vcam --example rizzy_deck_camera_extension
  EXTENSION="$APP/Contents/Library/SystemExtensions/$EXTENSION_ID.systemextension"
  mkdir -p "$EXTENSION/Contents/MacOS"
  sed "s/@TEAM@/$TEAM/g" "$PACKAGING/Camera.plist" >"$EXTENSION/Contents/Info.plist"
  cp "$BUILT/examples/rizzy_deck_camera_extension" "$EXTENSION/Contents/MacOS/$EXTENSION_ID"
  if [[ -n "${CAMERA_EXTENSION_PROFILE:-}" ]]; then
    cp "$CAMERA_EXTENSION_PROFILE" "$EXTENSION/Contents/embedded.provisionprofile"
  fi
  cp "$CAMERA_PROFILE" "$APP/Contents/embedded.provisionprofile"
  sed "s/@TEAM@/$TEAM/g" "$PACKAGING/Camera.entitlements.plist" >"$WORK/camera.plist"
  sed "s/@TEAM@/$TEAM/g" "$PACKAGING/entitlements-camera.plist" >"$WORK/app.plist"
  # What is inside is signed first, because the outer signature covers it.
  sign "$WORK/camera.plist" "$EXTENSION"
  RIGHTS="$WORK/app.plist"
fi
sign "$RIGHTS" "$APP"
codesign --verify --strict --deep --verbose=2 "$APP"

if [[ -n "${NOTARY_PROFILE:-}" ]]; then
  ditto -c -k --keepParent "$APP" "$WORK/app.zip"
  xcrun notarytool submit "$WORK/app.zip" --keychain-profile "$NOTARY_PROFILE" --wait
  xcrun stapler staple "$APP"
fi

echo
echo "$APP"
if [[ "$IDENTITY" == - ]]; then
  echo "Signed ad hoc. macOS forgets every permission when you build again; see SIGN_IDENTITY."
fi
if [[ -z "${CAMERA_PROFILE:-}" ]]; then
  echo "Without a camera of its own; the virtual camera uses OBS Studio. See CAMERA_PROFILE."
fi
