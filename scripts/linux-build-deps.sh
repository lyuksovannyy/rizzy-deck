#!/usr/bin/env bash
# Installs what a build on Ubuntu or Debian needs. For the machines of .github/workflows/build.yml and
# for containers: it installs packages with apt.
#
#   scripts/linux-build-deps.sh PREFIX
#
# deck-capture needs the headers of PipeWire 0.3.68: the crate libspa names a constant that came with it.
# An older system, such as Ubuntu 22.04 with 0.3.48, gets that version built into PREFIX, and
# PKG_CONFIG_PATH has to point there: the script prints the line, and writes it to $GITHUB_ENV if that is
# set. Only the build uses it. The program calls no function that is newer than 0.3.48, and takes the
# library of the computer it runs on.
set -euo pipefail

PIPEWIRE_VERSION=0.3.68
# The tag of that version. Git checks the content against it.
PIPEWIRE_COMMIT=950c4487e96c7941f58311a066f4ba8289ca984a

PREFIX="${1:?usage: scripts/linux-build-deps.sh PREFIX}"
SUDO=""
[[ "$(id -u)" == 0 ]] || SUDO=sudo

packages=(
  build-essential # ring, zstd, QuickJS, FreeType
  pkg-config
  libclang-dev # bindgen, for PipeWire and QuickJS
  libpipewire-0.3-dev
  libasound2-dev
  libxkbcommon-dev
  libxkbcommon-x11-dev
  libxcb1-dev
  libfontconfig-dev # font-kit; not linked in the end
  python3 # scripts/make-notices.py
)
export DEBIAN_FRONTEND=noninteractive
$SUDO apt-get update
$SUDO apt-get install --yes --no-install-recommends "${packages[@]}"

if pkg-config --atleast-version="$PIPEWIRE_VERSION" libpipewire-0.3; then
  echo "PipeWire $(pkg-config --modversion libpipewire-0.3) of the system is new enough"
  exit
fi

$SUDO apt-get install --yes --no-install-recommends ca-certificates git libdbus-1-dev meson ninja-build
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
git init --quiet "$WORK/pipewire"
git -C "$WORK/pipewire" fetch --quiet --depth 1 https://github.com/PipeWire/pipewire "$PIPEWIRE_COMMIT"
git -C "$WORK/pipewire" checkout --quiet FETCH_HEAD
# The library and the headers are all that is needed. What can be left out is.
meson setup "$WORK/build" "$WORK/pipewire" --prefix "$PREFIX" --libdir lib --buildtype release \
  -Dauto_features=disabled -Dexamples=disabled -Dtests=disabled \
  -Dpipewire-jack=disabled -Dpipewire-v4l2=disabled -Dsystemd-user-service=disabled \
  -Dflatpak=disabled -Dlegacy-rtkit=false -Dsession-managers=
ninja -C "$WORK/build" install >"$WORK/log" || {
  cat "$WORK/log"
  exit 1
}

path="$PREFIX/lib/pkgconfig"
[[ "$(PKG_CONFIG_PATH="$path" pkg-config --modversion libpipewire-0.3)" == "$PIPEWIRE_VERSION" ]]
echo "PKG_CONFIG_PATH=$path"
if [[ -n "${GITHUB_ENV:-}" ]]; then
  echo "PKG_CONFIG_PATH=$path" >>"$GITHUB_ENV"
fi
