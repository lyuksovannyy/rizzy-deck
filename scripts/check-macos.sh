#!/usr/bin/env bash
# Type-checks the workspace for macOS on a machine without Apple's SDK.
#
#   scripts/check-macos.sh                        every crate, test and example
#   scripts/check-macos.sh -p deck-audio          one crate
#   scripts/check-macos.sh clippy -p deck-audio   clippy, with warnings as errors
#
# "cargo check" never links, so the C parts of the dependencies need not exist: this puts stand-ins
# for the C compiler and the archiver in their place that make empty files. gpui-fast-apple writes
# placeholder shaders when DOCS_RS is set, since only Xcode can compile the real ones. The Rust code
# is checked in full. Linking and running are not, which takes a Mac.
#
# The results go to a target directory of their own. Never build a real application in it, or in any
# other directory that was used with stand-ins, without "cargo clean" first.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET="${MACOS_TARGET:-aarch64-apple-darwin}"
export CARGO_TARGET_DIR="${MACOS_CHECK_TARGET_DIR:-$HOME/.cache/rizzy-deck/target-macos-check}"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-8}"

STUBS="$CARGO_TARGET_DIR/stand-ins"
mkdir -p "$STUBS"

# Makes whatever file is asked for with -o, and answers the questions that the cc crate asks.
cat >"$STUBS/cc" <<'STUB'
#!/usr/bin/env bash
out=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    -o) out="$2"; shift ;;
    -o?*) out="${1#-o}" ;;
    --version | -v) echo "Apple clang version 17.0.0 (stand-in)" ;;
    -E) echo "clang" ;;
  esac
  shift
done
[[ -z "$out" ]] || { mkdir -p "$(dirname "$out")" && : >"$out"; }
STUB
# The archive is the first argument that is a file name.
cat >"$STUBS/ar" <<'STUB'
#!/usr/bin/env bash
for argument in "$@"; do
  case "$argument" in
    *.a) : >"$argument"; exit 0 ;;
  esac
done
STUB
chmod +x "$STUBS/cc" "$STUBS/ar"

NAME="${TARGET//-/_}"
export "CC_$NAME=$STUBS/cc" "CXX_$NAME=$STUBS/cc" "AR_$NAME=$STUBS/ar" "RANLIB_$NAME=true"
export DOCS_RS=1
# The cc crate asks xcrun for the SDK otherwise.
export SDKROOT="${SDKROOT:-/}"
export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-14.2}"

COMMAND=check
if [[ "${1:-}" == clippy ]]; then
  COMMAND=clippy
  shift
fi
SCOPE=("$@")
[[ ${#SCOPE[@]} -gt 0 ]] || SCOPE=(--workspace)

cd "$ROOT"
if [[ "$COMMAND" == clippy ]]; then
  exec cargo clippy "${SCOPE[@]}" --all-targets --target "$TARGET" -- -D warnings
fi
exec cargo check "${SCOPE[@]}" --all-targets --target "$TARGET"
