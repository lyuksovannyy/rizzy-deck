#!/usr/bin/env bash
# Sets up Rizzy Deck on Linux and macOS: installs what it needs, builds it and installs it for you.
# On Windows, use scripts\setup.ps1.
#
#   scripts/setup.sh                 packages and Rust, build, install, then offer the optional steps
#   scripts/setup.sh --dry-run       only print what it would run
#
# Steps. With any of these, only the named ones are done:
#   --deps         the packages and the Rust version that the build needs
#   --build        build the program
#   --install      install the built program with its launcher entry and icon
#   --optional     offer the optional steps one by one: programs, permissions, the virtual camera
#
# Options:
#   --yes          ask nothing and take the answer in capitals: [Y/n] is yes, [y/N] is no. So groups,
#                  device rules, kernel modules and drivers are never set up this way.
#   --dry-run      ask nothing and print every command instead of running it
#   --debug        a debug build: built faster, runs slower
#   --binary FILE  install this ready program and build nothing. --deps then installs only what it needs
#                  to run, and no Rust. On macOS it is the app, "Rizzy Deck.app".
#   --uninstall    remove what --install put in place; your settings and content stay
#   --help         this text
#
# Every command is shown before it runs, and sudo is used for single commands only. Running the script
# again does only what is still missing.
#
# Environment: CARGO_TARGET_DIR is where the build goes, PREFIX where Linux installs (~/.local), and
# SIGN_IDENTITY signs the app on macOS (see scripts/bundle-macos.sh).
#
# This has to run with the bash 3.2 of macOS: no associative arrays, no mapfile, no ${x,,}.
set -euo pipefail
# cd must go where it is told, and print nothing.
unset CDPATH

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SELF=scripts/setup.sh

# For scripts/test-setup.sh: a folder to look for /etc, /dev, /sys and the like in. Only with --dry-run.
FAKE="${RIZZY_DECK_SETUP_ROOT:-}"

DRY=no
YES=no
DEBUG=no
BINARY="" # a ready program, with its whole path
UNINSTALL=no
DEPS=no
BUILD=no
INSTALL=no
OPTIONAL=no

# What is said at the end.
SKIPPED=""
NOTES=""
UNDO=""
UPDATED=no # the package lists of apt
STARTS=yes # whether the ready program does
STEP="the start"
NL='
'

# ---------------------------------------------------------------- talking and running

say() { printf '%s\n' "$*"; }
title() { printf '\n== %s\n' "$*"; }
note() { NOTES="$NOTES  - $*$NL"; }
skipped() { SKIPPED="$SKIPPED  - $*$NL"; }
undo() { UNDO="$UNDO  - $1$NL      $2$NL"; }

# A command line as one could type it.
quoted() {
  local word out="" mark="'" quote="'\\''"
  for word in "$@"; do
    case "$word" in
      "" | *[!A-Za-z0-9_./:=@%+,-]*) word="'${word//$mark/$quote}'" ;;
    esac
    out="$out${out:+ }$word"
  done
  printf '%s' "$out"
}

again() {
  local flags=""
  [[ "$DEPS" == no ]] || flags="$flags --deps"
  [[ "$BUILD" == no ]] || flags="$flags --build"
  [[ "$INSTALL" == no ]] || flags="$flags --install"
  [[ "$OPTIONAL" == no ]] || flags="$flags --optional"
  [[ "$DEBUG" == no ]] || flags="$flags --debug"
  [[ -z "$BINARY" ]] || flags="$flags --binary $(quoted "$BINARY")"
  printf '%s%s' "$SELF" "$flags"
}

finish_lists() {
  [[ -z "$SKIPPED" ]] || printf '\nSkipped:\n%s' "$SKIPPED"
  [[ -z "$NOTES" ]] || printf '\nGood to know:\n%s' "$NOTES"
  [[ -z "$UNDO" ]] || printf '\nTo undo the optional steps:\n%s' "$UNDO"
}

# Ends the script. The steps that are done have cleared their flags, so "again" has what is left.
stop() {
  trap - EXIT
  finish_lists
  printf '\nStopped at: %s\n%s\n' "$STEP" "$*" >&2
  if [[ "$UNINSTALL" == no ]]; then
    printf 'To go on from here: %s\n' "$(again)" >&2
  fi
  exit 1
}

run() {
  say "  \$ $(quoted "$@")"
  [[ "$DRY" == no ]] || return 0
  if [[ "$1" == sudo ]] && ! command -v sudo >/dev/null; then
    stop "sudo is not installed. Run the last command above as root, without \"sudo\"."
  fi
  "$@" || stop "This command failed: $(quoted "$@")"
}

# The same for what the other steps can do without: a failure is only told to the caller.
try() {
  say "  \$ $(quoted "$@")"
  [[ "$DRY" == no ]] || return 0
  "$@"
}

# The same as "run" for a line with a pipe in it.
run_line() {
  say "  \$ $1"
  [[ "$DRY" == no ]] || return 0
  bash -o pipefail -c "$1" || stop "This command failed: $1"
}

# Asks a question with yes or no as the answer to just Enter.
ask() { # question, y or n
  local hint="[y/N]" answer
  [[ "$2" == n ]] || hint="[Y/n]"
  if [[ "$DRY" == yes ]]; then
    say "  ? $1 $hint (dry run: goes on as if yes)"
    return 0
  fi
  if [[ "$YES" == yes ]]; then
    say "  ? $1 $hint (--yes: $([[ "$2" == y ]] && echo yes || echo no))"
    [[ "$2" == y ]]
    return
  fi
  printf '  ? %s %s ' "$1" "$hint"
  if ! read -r answer; then
    say "(no answer: no)"
    return 1
  fi
  case "${answer:-$2}" in
    [yY]*) return 0 ;;
    *) return 1 ;;
  esac
}

# Writes a file of the system. Fails if there is another one, which is left alone.
system_file() { # path, content
  local content
  if [[ -e "$FAKE$1" ]]; then
    content="$(cat "$FAKE$1" 2>/dev/null || true)"
    if [[ "$content" == "$2" ]]; then
      say "  $1 is there already."
      return 0
    fi
    say "  $1 is there with other content, and is left alone:"
    printf '%s\n' "$content" | sed 's/^/    /'
    return 1
  fi
  run_line "echo $(quoted "$2") | sudo tee $1"
}

usage() { sed -n '2,/^# This has to run/{/^# This has to run/d;s/^# \{0,1\}//;p;}' "${BASH_SOURCE[0]}"; }

# ---------------------------------------------------------------- the system

os_value() { # key of /etc/os-release
  sed -n "s/^$1=//p" "$FAKE/etc/os-release" 2>/dev/null | head -n 1 | tr -d "\"'" || true
}

OS=""       # linux or macos
SYSTEM=""   # its name
FAMILY=""   # arch, debian, fedora, suse, macos, or empty for one this script does not know
MANAGER=""
UNKNOWN=""  # why FAMILY is empty

detect() {
  local name id related
  case "$(uname -s)" in
    Darwin)
      OS=macos
      FAMILY=macos
      SYSTEM="macOS $(sw_vers -productVersion)"
      return
      ;;
    Linux) OS=linux ;;
    *)
      echo "error: this script is for Linux and macOS; on Windows, run scripts\\setup.ps1" >&2
      exit 1
      ;;
  esac
  id="$(os_value ID)"
  related="$(os_value ID_LIKE)"
  SYSTEM="$(os_value PRETTY_NAME)"
  SYSTEM="${SYSTEM:-${id:-an unknown Linux}}"
  # These name Fedora, Arch or SUSE as relatives, but have other packages or a read-only system.
  case "$id" in
    rhel | centos | rocky | almalinux | ol | amzn)
      UNKNOWN="the packages of $SYSTEM differ from those of Fedora"
      return
      ;;
  esac
  case " $id $related " in
    *" steamos "* | *microos* | *-micro* | *" opensuse-aeon "* | *" opensuse-kalpa "*)
      UNKNOWN="the system of $SYSTEM is read-only"
      return
      ;;
  esac
  if [[ -e "$FAKE/run/ostree-booted" ]]; then
    UNKNOWN="the system of $SYSTEM is read-only; build in a container such as toolbox or distrobox"
    return
  fi
  for name in $id $related; do
    case "$name" in
      arch) FAMILY=arch MANAGER=pacman ;;
      debian | ubuntu) FAMILY=debian MANAGER=apt-get ;;
      fedora) FAMILY=fedora MANAGER=dnf ;;
      suse | opensuse | opensuse-tumbleweed | opensuse-leap) FAMILY=suse MANAGER=zypper ;;
      *) continue ;;
    esac
    break
  done
  if [[ -z "$FAMILY" ]]; then
    UNKNOWN="this script does not know the packages of $SYSTEM"
    return
  fi
  # These have an ffmpeg before 5.1 and a PipeWire that is far too old. The PipeWire of Debian 12 is only too
  # old for a build: check_libraries stops there.
  case "$(os_value UBUNTU_CODENAME) $(os_value VERSION_CODENAME)" in
    *focal* | *jammy* | *buster* | *bullseye*)
      FAMILY=""
      UNKNOWN="$SYSTEM is too old: so are its PipeWire and ffmpeg. Ubuntu 24.04 and Debian 13 work;
Debian 12 only runs a ready program (--binary), or needs newer PipeWire headers for a build"
      ;;
  esac
  # Before 16, several packages of Leap and SLES have other names or are not there.
  if [[ "$FAMILY" == suse ]]; then
    case "$(os_value VERSION_ID)" in
      12 | 12.* | 15 | 15.* | 42.*)
        FAMILY=""
        UNKNOWN="$SYSTEM is too old: it lacks some of the packages. Leap 16 and Tumbleweed work"
        ;;
    esac
  fi
}

# What a build needs, for whoever has to find the packages alone.
print_needs() {
  if [[ -n "$BINARY" ]]; then
    cat <<END

The program needs:
  - the libraries of PipeWire, ALSA, xkbcommon, xkbcommon-x11, xcb and Wayland, and fontconfig with a font
  - a graphics driver with Vulkan or OpenGL
  - PipeWire with WirePlumber and pipewire-pulse, for the mixer
  - xdg-desktop-portal with the part for your desktop, for screens and shortcuts on Wayland
  - ffmpeg 5.1 or later, for recording
  - xdg-utils, for opening addresses and choosing default programs

With all of that there, this installs the program:
  $SELF --install --binary $(quoted "$BINARY")
README.md describes the optional steps.
END
    return
  fi
  cat <<END

The build needs:
  - Rust $CHANNEL through rustup (https://rustup.rs)
  - a C and C++ compiler, make, pkg-config, git
  - clang with libclang
  - Python 3.8 or later, for the notices about the software in the program
  - the development files of PipeWire 0.3.68 or later with SPA, ALSA, xkbcommon, xkbcommon-x11, xcb and
    fontconfig. pkg-config calls them: $LIBRARIES
At run time:
  - a graphics driver with Vulkan or OpenGL
  - PipeWire with WirePlumber and pipewire-pulse, for the mixer
  - xdg-desktop-portal with the part for your desktop, for screens and shortcuts on Wayland
  - ffmpeg 5.1 or later, for recording
  - xdg-utils, for opening addresses and choosing default programs

With all of that installed, this builds and installs the program:
  $SELF --build --install
Without PipeWire's files, a program that cannot capture the screen on Wayland still builds:
  cargo build --release --locked -p rizzy-deck --no-default-features --features tsx,shazam
README.md describes the optional steps.
END
}

# ---------------------------------------------------------------- packages

CHANNEL="$(sed -n 's/^channel *= *"\(.*\)".*/\1/p' "$ROOT/rust-toolchain.toml")"
LIBRARIES="libpipewire-0.3 libspa-0.2 alsa xkbcommon xkbcommon-x11 xcb fontconfig"

build_packages() {
  case "$FAMILY" in
    arch) echo base-devel git curl clang libpipewire alsa-lib libxkbcommon libxkbcommon-x11 libxcb \
      fontconfig freetype2 python ;;
    debian) echo build-essential git curl pkg-config clang libclang-dev libpipewire-0.3-dev \
      libspa-0.2-dev libasound2-dev libxkbcommon-dev libxkbcommon-x11-dev libxcb1-dev \
      libfontconfig-dev libfreetype-dev python3 ;;
    fedora) echo gcc gcc-c++ make git curl pkgconf-pkg-config clang clang-devel pipewire-devel \
      alsa-lib-devel libxkbcommon-devel libxkbcommon-x11-devel libxcb-devel fontconfig-devel \
      freetype-devel python3 ;;
    suse) echo gcc gcc-c++ make git curl pkgconf-pkg-config clang clang-devel pipewire-devel \
      alsa-devel libxkbcommon-devel libxkbcommon-x11-devel libxcb-devel fontconfig-devel \
      freetype2-devel python3 ;;
  esac
}

# What a ready program needs to run: the libraries it is linked to, those of Wayland, which it loads itself,
# and fontconfig, whose files say where the fonts are. Graphics drivers are left to check_graphics.
run_packages() {
  local new=t64 version
  case "$FAMILY" in
    arch) echo libpipewire alsa-lib libxkbcommon libxkbcommon-x11 libxcb wayland fontconfig ;;
    debian)
      # Two names have a t64 since Debian 13 and Ubuntu 24.04. The old ones are no real packages there, so
      # apt may refuse them and dpkg never calls them installed.
      version="$(dpkg-query -W -f='${Version}' libc6 2>/dev/null || true)"
      if [[ -n "$version" ]] && dpkg --compare-versions "$version" lt 2.38; then new=""; fi
      echo "libpipewire-0.3-0$new" "libasound2$new" libxkbcommon0 libxkbcommon-x11-0 libxcb1 \
        libwayland-client0 libwayland-egl1 fontconfig
      ;;
    fedora) echo pipewire-libs alsa-lib libxkbcommon libxkbcommon-x11 libxcb libwayland-client \
      libwayland-egl fontconfig ;;
    suse) echo libpipewire-0_3-0 libasound2 libxkbcommon0 libxkbcommon-x11-0 libxcb1 \
      libwayland-client0 libwayland-egl1 fontconfig ;;
  esac
}

# Those of the given packages that are not installed. Only asks the package database.
missing_packages() {
  local package out=""
  for package in "$@"; do
    case "$FAMILY" in
      arch) pacman -T "$package" >/dev/null 2>&1 && continue ;;
      debian)
        [[ "$(dpkg-query -W -f='${db:Status-Status}' "$package" 2>/dev/null)" != installed ]] || continue
        ;;
      fedora | suse) rpm -q --whatprovides "$package" >/dev/null 2>&1 && continue ;;
      macos) brew list "$package" >/dev/null 2>&1 && continue ;;
    esac
    out="$out${out:+ }$package"
  done
  printf '%s' "$out"
}

# Packages that dpkg was unpacking when it was killed. Only installing them again helps.
torn_packages() {
  dpkg-query -W -f='${db:Status-Eflag} ${Package}\n' 2>/dev/null | sed -n 's/^reinstreq //p' | tr '\n' ' ' || true
}

# After an installation that was cut off, apt refuses everything until dpkg has finished it.
finish_dpkg() { # words that go before the commands
  local sure="" torn done=yes
  [[ "$YES" == no ]] || sure=-y
  if ! compgen -G "$FAKE/var/lib/dpkg/updates/[0-9]*" >/dev/null; then
    [[ -n "$(torn_packages)" ]] || return 0
  fi
  say "  An earlier installation of packages was cut off. This finishes it first."
  try "$@" dpkg --configure -a || done=no
  torn="$(torn_packages)"
  if [[ -n "$torn" ]]; then
    # shellcheck disable=SC2086 # a list of names
    run "$@" apt-get install ${sure:+"$sure"} --reinstall $torn
  elif [[ "$done" == no ]]; then
    run "$@" apt-get install ${sure:+"$sure"} --fix-broken
  fi
}

install_packages() {
  local sure=""
  # Without --yes, the package manager asks once more and shows what else comes along.
  case "$FAMILY" in
    arch)
      [[ "$YES" == no ]] || sure=--noconfirm
      say "  If pacman does not find a file, update the whole system first: sudo pacman -Syu"
      run sudo pacman -S --needed ${sure:+"$sure"} "$@"
      ;;
    debian)
      [[ "$UPDATED" == yes ]] || run sudo apt-get update
      UPDATED=yes
      if [[ "$YES" == yes ]]; then
        # -y does not answer the questions of the packages themselves.
        finish_dpkg sudo env DEBIAN_FRONTEND=noninteractive
        run sudo env DEBIAN_FRONTEND=noninteractive apt-get install -y "$@"
      else
        finish_dpkg sudo
        run sudo apt-get install "$@"
      fi
      ;;
    fedora)
      [[ "$YES" == no ]] || sure=-y
      run sudo dnf install ${sure:+"$sure"} "$@"
      ;;
    suse)
      [[ "$YES" == no ]] || sure=--non-interactive
      run sudo zypper ${sure:+"$sure"} install "$@"
      ;;
    macos) run brew install "$@" ;;
  esac
}

removal() { # packages
  case "$FAMILY" in
    arch) echo "sudo pacman -Rs $*" ;;
    debian) echo "sudo apt-get remove $*" ;;
    fedora) echo "sudo dnf remove $*" ;;
    suse) echo "sudo zypper remove $*" ;;
    macos) echo "brew uninstall $*" ;;
  esac
}

# ---------------------------------------------------------------- packages and Rust

RUSTUP_LINE="curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain none"
MISSING=""
TOOLS=yes # Apple's command line tools
RUSTUP=no
TOOLCHAIN=no
STANDARD=yes # Rust's standard library for the processor of this Mac

# What the app is built for. Under Rosetta "uname -m" names the wrong processor.
mac_target() {
  if [[ -n "${TARGET:-}" ]]; then
    printf '%s' "$TARGET"
  elif [[ "$(sysctl -n hw.optional.arm64 2>/dev/null || true)" == 1 ]]; then
    printf '%s' aarch64-apple-darwin
  else
    printf '%s' x86_64-apple-darwin
  fi
}

look_for_rust() {
  RUSTUP=no
  TOOLCHAIN=no
  STANDARD=yes
  # A shell that was open during the installation does not have it in its PATH yet.
  command -v rustup >/dev/null || PATH="${CARGO_HOME:-$HOME/.cargo}/bin:$PATH"
  command -v rustup >/dev/null || return 0
  RUSTUP=yes
  case "$NL$(rustup toolchain list 2>/dev/null || true)" in
    *"$NL$CHANNEL"*) TOOLCHAIN=yes ;;
  esac
  # An Intel rustup that was moved to a newer Mac brings only the library for Intel.
  if [[ "$OS" == macos && "$TOOLCHAIN" == yes ]]; then
    case "$NL$(rustup target list --installed --toolchain "$CHANNEL" 2>/dev/null || true)$NL" in
      *"$NL$(mac_target)$NL"*) ;;
      *) STANDARD=no ;;
    esac
  fi
}

look_for_deps() {
  if [[ -n "$BINARY" ]]; then
    # shellcheck disable=SC2046 # a list of names
    [[ "$OS" == macos ]] || MISSING="$(missing_packages $(run_packages))"
    return
  elif [[ "$OS" == linux ]]; then
    # shellcheck disable=SC2046 # a list of names
    MISSING="$(missing_packages $(build_packages))"
  elif ! xcode-select -p >/dev/null 2>&1; then
    TOOLS=no
  fi
  look_for_rust
}

plan_deps() {
  if [[ -n "$BINARY" ]]; then
    if [[ -n "$MISSING" ]]; then
      say "  Packages   only to run it, with $MANAGER, which needs root: $MISSING"
    else
      say "  Packages   everything that the program needs to run is installed"
    fi
    say "  Rust       not needed for a ready program"
    return
  elif [[ "$OS" == macos ]]; then
    if [[ "$TOOLS" == yes ]]; then
      say "  Packages   the command line tools of Apple are installed"
    else
      say "  Packages   the command line tools of Apple, about 3 GB on disk"
    fi
  elif [[ -n "$MISSING" ]]; then
    say "  Packages   with $MANAGER, which needs root: $MISSING"
  else
    say "  Packages   everything that the build needs is installed"
  fi
  if [[ "$STANDARD" == no ]]; then
    say "  Rust       $CHANNEL is installed, but not its library for $(mac_target)"
  elif [[ "$TOOLCHAIN" == yes ]]; then
    say "  Rust       $CHANNEL is installed"
  elif [[ "$RUSTUP" == yes ]]; then
    say "  Rust       $CHANNEL, through your rustup"
  else
    say "  Rust       rustup from https://sh.rustup.rs and Rust $CHANNEL, for your user only"
  fi
}

do_run_deps() {
  STEP="installing what the program needs to run"
  title "Packages to run the program"
  if [[ -n "$MISSING" ]]; then
    ask "Install the missing packages with $MANAGER? This needs root." y ||
      stop "The program needs these packages: $MISSING"
    # shellcheck disable=SC2086 # a list of names
    install_packages $MISSING
  else
    say "  Nothing to install; the packages are there."
  fi
  # Otherwise the optional steps do it.
  [[ "$OS" == macos || "$OPTIONAL" == yes ]] || check_graphics
  DEPS=no
}

do_deps() {
  STEP="installing what the build needs"
  title "Packages and Rust"
  if [[ "$OS" == macos && "$TOOLS" == no ]]; then
    ask "Install the command line tools of Apple? macOS asks for your password." y ||
      stop "The build needs a compiler."
    run xcode-select --install
    if [[ "$DRY" == no ]]; then
      stop "macOS has opened a window that installs them. Wait until it is done."
    fi
  elif [[ -n "$MISSING" ]]; then
    ask "Install the missing packages with $MANAGER? This needs root." y ||
      stop "The build needs these packages: $MISSING"
    # shellcheck disable=SC2086 # a list of names
    install_packages $MISSING
  else
    say "  Nothing to install; the packages are there."
  fi

  if [[ "$RUSTUP" == no ]]; then
    say "  Rust comes through rustup, its official installer. It is downloaded and run, puts Rust into"
    say "  ~/.cargo and ~/.rustup, and adds ~/.cargo/bin to the PATH in your shell's profile."
    ask "Download and run the installer of rustup?" y ||
      stop "The build needs Rust $CHANNEL. Install rustup yourself: https://rustup.rs"
    run_line "$RUSTUP_LINE"
    if [[ "$DRY" == no ]]; then
      look_for_rust
      [[ "$RUSTUP" == yes ]] || stop "rustup was installed, but is not in ~/.cargo/bin."
    fi
  fi
  if [[ "$TOOLCHAIN" == no ]]; then
    if [[ "$OS" == macos ]]; then
      run rustup toolchain install "$CHANNEL" --profile minimal -c rustfmt -c clippy --target "$(mac_target)"
    else
      run rustup toolchain install "$CHANNEL" --profile minimal -c rustfmt -c clippy
    fi
  elif [[ "$STANDARD" == no ]]; then
    run rustup target add --toolchain "$CHANNEL" "$(mac_target)"
  else
    say "  Nothing to install; Rust $CHANNEL is there."
  fi
  DEPS=no
}

# ---------------------------------------------------------------- building and installing

PROFILE=release

# Whether target_dir can tell. The cargo of rustup would first download the whole toolchain if it is not
# there yet, and a dry run does not ask cargo at all. Needs look_for_rust.
knows_target_dir() {
  [[ -n "${CARGO_TARGET_DIR:-}" || "$OS" == macos ]] ||
    [[ "$DRY" == no && ("$RUSTUP" == no || "$TOOLCHAIN" == yes) ]]
}

# Where the build goes. Cargo's own configuration can say so, too, and only cargo knows it.
target_dir() {
  local dir="${CARGO_TARGET_DIR:-}"
  if [[ "$OS" == macos ]]; then
    dir="${dir:-$HOME/.cache/rizzy-deck/target}"
  elif [[ -z "$dir" ]] && knows_target_dir && command -v cargo >/dev/null; then
    dir="$(RUSTUP_AUTO_INSTALL=0 cargo metadata --format-version 1 --no-deps 2>/dev/null |
      sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p' || true)"
  fi
  dir="${dir:-$ROOT/target}"
  case "$dir" in
    /*) printf '%s' "$dir" ;;
    *) printf '%s' "$ROOT/$dir" ;;
  esac
}

app_path() {
  if [[ -w "$FAKE/Applications" ]]; then
    printf '%s' "/Applications/Rizzy Deck.app"
  else
    printf '%s' "$HOME/Applications/Rizzy Deck.app"
  fi
}

check_libraries() {
  local name missing=""
  [[ "$OS" == linux && "$DRY" == no ]] || return 0
  command -v pkg-config >/dev/null || stop "pkg-config is missing. $SELF --deps installs it."
  for name in $LIBRARIES; do
    pkg-config --exists "$name" || missing="$missing $name"
  done
  [[ -z "$missing" ]] ||
    stop "The development files of these libraries are missing:$missing. $SELF --deps installs them."
  # The crate libspa names SPA_MEDIA_SUBTYPE_opus, which came with that version. Only headers are at stake.
  pkg-config --atleast-version=0.3.68 libpipewire-0.3 ||
    stop "PipeWire is $(pkg-config --modversion libpipewire-0.3), and the build needs the headers of 0.3.68 or later.
On Debian 12, this builds them and touches nothing of the system but packages for it:
  scripts/linux-build-deps.sh \"\$HOME/.cache/rizzy-deck/pipewire\"
  export PKG_CONFIG_PATH=\"\$HOME/.cache/rizzy-deck/pipewire/lib/pkgconfig\""
}

do_build() {
  STEP="building"
  title "Build"
  look_for_rust
  if [[ "$DRY" == no ]] && ! command -v cargo >/dev/null; then
    stop "cargo is missing. $SELF --deps installs it."
  fi
  check_libraries
  if [[ "$DRY" == no ]] && ! command -v python3 >/dev/null; then
    stop "python3 is missing. $SELF --deps installs it."
  fi
  if [[ "$OS" == macos ]]; then
    [[ "$DRY" == yes || "$STANDARD" == yes ]] ||
      stop "Rust has no standard library for $(mac_target). $SELF --deps installs it."
    if [[ "$DEBUG" == yes ]]; then
      run env "TARGET=$(mac_target)" scripts/bundle-macos.sh --debug
    else
      run env "TARGET=$(mac_target)" scripts/bundle-macos.sh
    fi
  elif [[ "$DEBUG" == yes ]]; then
    run cargo build --locked -p rizzy-deck
  else
    run cargo build --release --locked -p rizzy-deck
  fi
  # The app for macOS has them inside already.
  [[ "$OS" == macos ]] || run scripts/make-notices.py "$(target_dir)/$PROFILE/licenses"
  BUILD=no
}

# The nearest folder that exists says whether this user can install there.
needs_root() {
  local dir="${DESTDIR:-}$PREFIX"
  while [[ ! -e "$dir" ]]; do dir="$(dirname "$dir")"; done
  [[ ! -w "$dir" ]]
}

linux_install() { # arguments of packaging/linux/install.sh
  if needs_root; then
    ask "$PREFIX is not yours to write. Use root there?" y || stop "Choose another PREFIX."
    run sudo env "PREFIX=$PREFIX" "DESTDIR=${DESTDIR:-}" packaging/linux/install.sh "$@"
  else
    run packaging/linux/install.sh "$@"
  fi
}

quit_app() { # the app
  local tries=0
  if [[ "$DRY" == no ]] && ! pgrep -x rizzy-deck >/dev/null; then return 0; fi
  say "  If Rizzy Deck runs, it has to quit first."
  run "$1/Contents/MacOS/rizzy-deck" quit
  [[ "$DRY" == no ]] || return 0
  while pgrep -x rizzy-deck >/dev/null; do
    tries=$((tries + 1))
    [[ $tries -le 20 ]] || stop "Rizzy Deck still runs. Quit it from its menu."
    sleep 0.5
  done
}

# A ready program can be from a newer system, or miss a library. Better known before it takes the place of
# one that works. --version needs no display.
check_binary() {
  local program="$BINARY" answer
  [[ -n "$BINARY" && "$DRY" == no ]] || return 0
  [[ "$OS" == linux ]] || program="$BINARY/Contents/MacOS/rizzy-deck"
  if answer="$("$program" --version 2>&1 </dev/null)"; then
    say "  It starts here: $(printf '%s' "$answer" | head -n 1)"
    return
  fi
  say "  This program does not start on this system:"
  printf '%s\n' "$answer" | head -n 5 | sed 's/^/    /'
  case "$answer" in
    *GLIBC*"not found"*)
      say "  It was built on a newer system than this one, and no package changes that. Build it here, without"
      say "  --binary, or take one that was built on a system as old as this one."
      ;;
    *"shared librar"*) say "  A library is missing. $SELF --deps --binary $(quoted "$BINARY") installs those it needs." ;;
  esac
  ask "Install it anyway?" n || stop "The program does not start on this system, so it was not installed."
  STARTS=no
  note "The installed program does not start on this system; see above."
}

macos_install() {
  local built app
  built="${BINARY:-$(target_dir)/bundle/Rizzy Deck.app}"
  app="$(app_path)"
  if [[ "$DRY" == no ]]; then
    [[ -d "$built" ]] || stop "There is no app at $built. $SELF --build makes it."
    if [[ -d "$app" ]] && diff -rq "$built" "$app" >/dev/null 2>&1; then
      say "  This build is installed already as $app; nothing to do."
      return
    fi
  fi
  if [[ -d "$app" ]]; then quit_app "$app"; fi
  [[ -d "$(dirname "$app")" ]] || run mkdir -p "$(dirname "$app")"
  # Next to it first, so that a full disk does not cost the old one.
  run rm -rf "$app.new"
  run ditto "$built" "$app.new"
  run rm -rf "$app"
  run mv "$app.new" "$app"
}

do_install() {
  local built
  STEP="installing"
  title "Install"
  check_binary
  if [[ "$OS" == macos ]]; then
    macos_install
  elif [[ -n "$BINARY" ]]; then
    linux_install "$BINARY"
  else
    look_for_rust
    built="$(target_dir)/$PROFILE/rizzy-deck"
    if [[ "$DRY" == yes && -z "${CARGO_TARGET_DIR:-}" ]]; then
      say "  (If cargo's configuration names another target directory, the program is taken from there.)"
    elif [[ "$DRY" == no && ! -x "$built" ]]; then
      stop "There is no program at $built. $SELF --build makes it."
    fi
    linux_install "$built"
  fi
  INSTALL=no
}

data_places() {
  if [[ -n "${RIZZY_DECK_HOME:-}" ]]; then
    say "  $RIZZY_DECK_HOME (RIZZY_DECK_HOME)"
  elif [[ "$OS" == macos ]]; then
    say "  $HOME/Library/Application Support/rizzy-deck    settings, content and log"
    say "  $HOME/Library/Caches/rizzy-deck                 can be deleted at any time"
  else
    say "  ${XDG_CONFIG_HOME:-$HOME/.config}/rizzy-deck          settings"
    say "  ${XDG_DATA_HOME:-$HOME/.local/share}/rizzy-deck     macros, sounds, scenes, clipboard history"
    say "  ${XDG_STATE_HOME:-$HOME/.local/state}/rizzy-deck     log"
    say "  ${XDG_CACHE_HOME:-$HOME/.cache}/rizzy-deck           can be deleted at any time"
  fi
}

do_uninstall() {
  local app autostart build files
  STEP="removing"
  title "Remove Rizzy Deck"
  if [[ "$OS" == macos ]]; then
    app="$(app_path)"
    if [[ "$DRY" == no && ! -d "$app" ]]; then
      say "  There is no $app; nothing to remove."
    else
      say "  macOS keeps the permissions of the app. To forget them as well, answer no and run this first,"
      say "  because it needs the app to be there: tccutil reset All dev.rizzy.deck"
      if [[ -d "$FAKE$app/Contents/Library/SystemExtensions" ]]; then
        say "  This app has a camera extension, which macOS keeps apart from it. To remove that, too, answer no"
        say "  and move the app to the Trash in the Finder, which offers it. This shows what is left:"
        say "  systemextensionsctl list"
      fi
      ask "Remove $app?" y || exit 0
      quit_app "$app"
      run rm -rf "$app"
    fi
    autostart="$HOME/Library/LaunchAgents/dev.rizzy.deck.plist"
    note "If Rizzy Deck is still listed in System Settings > Privacy & Security, remove it there."
  else
    if [[ "$DRY" == no && ! -e "${DESTDIR:-}$PREFIX/bin/rizzy-deck" &&
      ! -e "${DESTDIR:-}$PREFIX/share/applications/rizzy-deck.desktop" ]]; then
      say "  Rizzy Deck is not installed in $PREFIX; nothing to remove."
    else
      ask "Remove the program, its launcher entry and icon from $PREFIX?" y || exit 0
      linux_install --uninstall
    fi
    autostart="${XDG_CONFIG_HOME:-$HOME/.config}/autostart/rizzy-deck.desktop"
    note "If it still runs, quit it from the tray."
    [[ ! -e "$FAKE$RULE_FILE" ]] || undo_uinput
    files="$(camera_files)"
    # shellcheck disable=SC2086 # a list of names
    [[ -z "$files" ]] || undo_camera $files
    case " $(id -nG "$(id -un)") " in *" input "*) undo_input ;; esac
  fi
  look_for_rust
  build="$(target_dir)"
  [[ ! -d "$build" ]] || note "The build is still in $build. Delete that folder if nothing else is built there."
  [[ ! -e "$autostart" ]] || note "The app added itself to the login. Remove that with: rm $(quoted "$autostart")"
  title "Your settings and content are still there"
  data_places
  finish_lists
  exit 0
}

# ---------------------------------------------------------------- optional steps

# The languages of the user as tesseract calls them. English is always one.
ocr_languages() {
  local name code out="eng"
  for name in ${LC_ALL:-} ${LC_MESSAGES:-} ${LANG:-} $(printf '%s' "${LANGUAGE:-}" | tr : ' '); do
    case "$name" in
      zh_TW* | zh_HK*) code=chi_tra ;;
      zh*) code=chi_sim ;;
      ar*) code=ara ;; be*) code=bel ;; bg*) code=bul ;; ca*) code="cat" ;; cs*) code=ces ;;
      da*) code=dan ;; de*) code=deu ;; el*) code=ell ;; es*) code=spa ;; et*) code=est ;;
      fa*) code=fas ;; fi*) code=fin ;; fr*) code=fra ;; he*) code=heb ;; hi*) code=hin ;;
      hr*) code=hrv ;; hu*) code=hun ;; id*) code=ind ;; it*) code=ita ;; ja*) code=jpn ;;
      ka*) code=kat ;; ko*) code=kor ;; lt*) code=lit ;; lv*) code=lav ;; nb* | nn* | no*) code=nor ;;
      nl*) code=nld ;; pl*) code=pol ;; pt*) code=por ;; ro*) code=ron ;; ru*) code=rus ;;
      sk*) code=slk ;; sl*) code=slv ;; sr*) code=srp ;; sv*) code=swe ;; th*) code=tha ;;
      tr*) code=tur ;; uk*) code=ukr ;; vi*) code=vie ;;
      *) continue ;;
    esac
    case " $out " in *" $code "*) ;; *) out="$out $code" ;; esac
  done
  printf '%s' "$out"
}

ocr_packages() {
  local language
  case "$FAMILY" in
    arch | fedora) echo tesseract ;;
    debian | suse) echo tesseract-ocr ;;
    macos) echo tesseract tesseract-lang ;; # all languages in one
  esac
  for language in $(ocr_languages); do
    case "$FAMILY" in
      arch) echo "tesseract-data-$language" ;;
      debian) echo "tesseract-ocr-$(printf '%s' "$language" | tr _ -)" ;;
      fedora) echo "tesseract-langpack-$language" ;;
      suse) echo "tesseract-ocr-traineddata-$language" ;;
    esac
  done
}

# Major and minor version of ffmpeg, empty for one that is not numbered.
ffmpeg_version() {
  ffmpeg -version 2>/dev/null |
    sed -n '1s/^ffmpeg version [^0-9]\{0,1\}\([0-9]\{1,3\}\)\.\([0-9]*\).*/\1 \2/p'
}

ffmpeg_is_old() {
  local version major minor
  version="$(ffmpeg_version || true)"
  [[ -n "$version" ]] || return 1
  major="${version% *}"
  minor="${version#* }"
  [[ "$major" -lt 5 || ("$major" -eq 5 && "${minor:-0}" -lt 1) ]]
}

fusion() { rpm -q rpmfusion-free-release >/dev/null 2>&1; }

check_encoders() {
  local encoders
  command -v ffmpeg >/dev/null || return 0
  encoders="$(ffmpeg -hide_banner -encoders 2>/dev/null || true)"
  case "$encoders" in
    *libx264* | *libx265* | *libsvtav1*) return 0 ;;
  esac
  case "$FAMILY" in
    fedora) note "Your ffmpeg has no software encoder for video, so recording needs one in the graphics card. The ffmpeg of RPM Fusion has them: https://rpmfusion.org/Configuration, then $SELF --optional" ;;
    suse) note "Your ffmpeg has no software encoder for video, so recording needs one in the graphics card. The ffmpeg of the Packman repository has them." ;;
    *) note "Your ffmpeg has no software encoder for video, so recording needs one in the graphics card." ;;
  esac
}

has_brew() { command -v brew >/dev/null; }

needs_brew() { # what is missing without it
  say "  It comes through Homebrew, which is not installed. Get it from https://brew.sh and run"
  say "  $SELF --optional again, or install this yourself."
  skipped "$1 (needs Homebrew)"
}

# Where the app looks, too. A new Homebrew is in the PATH only after a change to the profile.
find_brew() {
  local dir
  for dir in /opt/homebrew/bin /usr/local/bin /opt/local/bin; do
    case ":$PATH:" in
      *":$FAKE$dir:"*) ;;
      *) [[ ! -d "$FAKE$dir" ]] || PATH="$PATH:$FAKE$dir" ;;
    esac
  done
}

step_ffmpeg() {
  local package=ffmpeg sure=""
  STEP="installing ffmpeg"
  title "ffmpeg, for recording and instant replay"
  if command -v ffmpeg >/dev/null; then
    if ffmpeg_is_old; then
      say "  Your ffmpeg is older than 5.1, which recording needs. Update it with your system."
      note "ffmpeg is older than 5.1, so recording does not work."
      return
    fi
    if [[ "$FAMILY" != fedora ]] || ! fusion || [[ -n "$(missing_packages ffmpeg-free)" ]]; then
      say "  It is there already."
      check_encoders
      return
    fi
    say "  Yours is ffmpeg-free, which lacks some encoders. RPM Fusion is set up and has the full one."
    if ask "Replace ffmpeg-free with ffmpeg?" y; then
      [[ "$YES" == no ]] || sure=-y
      run sudo dnf swap ${sure:+"$sure"} ffmpeg-free ffmpeg --allowerasing
      undo "ffmpeg:" "sudo dnf swap ffmpeg ffmpeg-free --allowerasing"
    else
      skipped "the full ffmpeg"
    fi
    return
  fi
  if [[ "$OS" == macos ]] && ! has_brew; then
    say "  Everything else works without it."
    needs_brew "ffmpeg: nothing can be recorded without it"
    return
  fi
  if [[ "$FAMILY" == fedora ]] && ! fusion; then package=ffmpeg-free; fi
  # Leap has two that both provide "ffmpeg".
  if [[ "$FAMILY" == suse && "$(os_value ID)" == opensuse-leap ]]; then package=ffmpeg-7; fi
  say "  Everything else works without it. It installs the package $package."
  if [[ "$FAMILY" == fedora ]] && fusion; then
    # Those of other programs, without ffmpeg-free itself. They conflict with the ones of RPM Fusion.
    say "  It is that of RPM Fusion. If Fedora's own libraries (libavcodec-free and so on) are there, it takes"
    say "  their place."
    sure=--allowerasing
  fi
  if ask "Install ffmpeg?" y; then
    install_packages ${sure:+"$sure"} "$package"
    undo "ffmpeg:" "$(removal "$package")"
    check_encoders
  else
    skipped "ffmpeg: nothing can be recorded without it"
  fi
}

step_ocr() {
  local packages
  STEP="installing tesseract"
  title "tesseract, for reading text on the screen"
  # shellcheck disable=SC2046 # a list of names
  packages="$(missing_packages $(ocr_packages))"
  if [[ -z "$packages" ]]; then
    say "  It is there already, with your languages: $(ocr_languages)."
    return
  fi
  if [[ "$OS" == macos ]]; then
    if command -v tesseract >/dev/null && [[ -n "$(missing_packages tesseract)" ]]; then
      say "  It is there already, but not from Homebrew. \"tesseract --list-langs\" shows its languages."
      return
    elif ! has_brew; then
      say "  This version of Rizzy Deck reads text on Linux only; on macOS it is for a coming one."
      needs_brew "tesseract: not needed yet"
      return
    fi
  fi
  if [[ "$OS" == macos ]]; then
    say "  This version of Rizzy Deck reads text on Linux only; on macOS it is for a coming one."
  else
    say "  Rizzy Deck reads text on the screen with it, on this computer. QR codes and barcodes need nothing."
  fi
  say "  The languages are those of your system and English: $(ocr_languages)."
  say "  It installs: $packages"
  if ask "Install tesseract now?" n; then
    # shellcheck disable=SC2086 # a list of names
    install_packages $packages
    # shellcheck disable=SC2086 # a list of names
    undo "tesseract:" "$(removal $packages)"
  else
    if [[ "$OS" == macos ]]; then
      skipped "tesseract: not needed yet"
    else
      skipped "tesseract: text on the screen is not read; the page Scan shows the command"
    fi
  fi
}

portal_package() {
  case ":${XDG_CURRENT_DESKTOP:-}:" in
    *:KDE:*)
      if [[ "$FAMILY" == suse ]]; then echo xdg-desktop-portal-kde6; else echo xdg-desktop-portal-kde; fi
      ;;
    *:GNOME:* | *:niri:*) echo xdg-desktop-portal-gnome ;;
    *:Hyprland:*)
      # Fedora has none, and Debian and Ubuntu only in new versions.
      case "$FAMILY" in
        fedora) ;;
        debian) if apt-cache show xdg-desktop-portal-hyprland >/dev/null 2>&1; then
          echo xdg-desktop-portal-hyprland
        fi ;;
        *) echo xdg-desktop-portal-hyprland ;;
      esac
      ;;
    *:sway:* | *:wlroots:* | *:river:*) echo xdg-desktop-portal-wlr ;;
  esac
}

desktop_packages() {
  case "$FAMILY" in
    arch) echo pipewire wireplumber pipewire-pulse ;;
    debian) echo pipewire pipewire-bin wireplumber pipewire-pulse ;;
    fedora) echo pipewire pipewire-utils wireplumber pipewire-pulseaudio ;;
    suse) echo pipewire pipewire-tools wireplumber pipewire-pulseaudio ;;
  esac
  echo xdg-desktop-portal
  portal_package
  # Opens addresses, and makes the program the default for files when the user asks for that in its settings.
  echo xdg-utils
  # Any font with colored emojis will do.
  if [[ -z "$(fc-list :lang=und-zsye 2>/dev/null || true)" ]]; then
    case "$FAMILY" in
      arch) echo noto-fonts-emoji ;;
      debian) echo fonts-noto-color-emoji ;;
      fedora) echo google-noto-color-emoji-fonts ;;
      suse) echo google-noto-coloremoji-fonts ;;
    esac
  fi
}

step_desktop() {
  local packages answer=y units="pipewire.socket pipewire-pulse.socket wireplumber.service"
  STEP="installing PipeWire and the portals"
  title "PipeWire, the desktop portal, xdg-utils and an emoji font"
  say "  PipeWire with WirePlumber is for the mixer, routes and the virtual microphone; the portal for"
  say "  capturing screens and for shortcuts on Wayland."
  # shellcheck disable=SC2046 # a list of names
  packages="$(missing_packages $(desktop_packages))"
  if [[ -z "$packages" ]]; then
    say "  All of it is installed."
  else
    say "  Missing: $packages"
    case " $packages " in
      *" pipewire-pulse "* | *" pipewire-pulseaudio "*)
        if [[ -z "$(missing_packages pulseaudio)" ]]; then
          say "  Your sound server is PulseAudio. PipeWire takes its place for all programs."
          answer=n
        fi
        ;;
    esac
    if ask "Install the missing packages?" "$answer"; then
      # shellcheck disable=SC2086 # a list of names
      install_packages $packages
      # shellcheck disable=SC2086 # a list of names
      undo "PipeWire, portal and font (other programs may use them by now):" "$(removal $packages)"
    else
      skipped "packages for sound and the portal: $packages"
      return
    fi
  fi
  command -v systemctl >/dev/null || return 0
  if ! systemctl --user is-active --quiet pipewire.socket pipewire.service 2>/dev/null; then
    # Such as in a container, after "su", or in WSL without systemd.
    if ! systemctl --user show-environment >/dev/null 2>&1; then
      say "  PipeWire does not run for your user, and systemd cannot be asked to start it from here."
      skipped "starting PipeWire. If the mixer lacks it after the next login: systemctl --user enable --now $units"
      return
    fi
    say "  PipeWire does not run for your user. This starts it now and at every login."
    # shellcheck disable=SC2086 # a list of names
    if ! ask "Start PipeWire?" y; then
      skipped "starting PipeWire: the mixer has no virtual devices without it"
    elif try systemctl --user enable --now $units; then
      undo "PipeWire at login:" "systemctl --user disable --now $units"
    else
      say "  That did not work; see the message above. The other steps go on."
      skipped "starting PipeWire: systemd could not do it"
    fi
  fi
}

check_graphics() {
  local packages=""
  if compgen -G "$FAKE/usr/share/vulkan/icd.d/*.json" >/dev/null ||
    compgen -G "$FAKE/etc/vulkan/icd.d/*.json" >/dev/null ||
    compgen -G "$FAKE/usr/share/glvnd/egl_vendor.d/*.json" >/dev/null; then
    return
  fi
  case "$FAMILY" in
    arch) packages="vulkan-icd-loader with vulkan-radeon, vulkan-intel or nvidia-utils" ;;
    debian) packages="libvulkan1 mesa-vulkan-drivers libegl1" ;;
    fedora) packages="vulkan-loader mesa-vulkan-drivers mesa-libEGL" ;;
    suse) packages="libvulkan1 with libvulkan_radeon or libvulkan_intel, Mesa-libEGL1 Mesa-dri" ;;
  esac
  note "No graphics driver with Vulkan or OpenGL was found, and the window needs one. Install that of your graphics card; this script does not choose it: $packages"
}

RULE_FILE=/etc/udev/rules.d/60-rizzy-deck-uinput.rules
SEAT_RULE='KERNEL=="uinput", SUBSYSTEM=="misc", OPTIONS+="static_node=uinput", TAG+="uaccess"'
GROUP_RULE='KERNEL=="uinput", SUBSYSTEM=="misc", OPTIONS+="static_node=uinput", GROUP="input", MODE="0660"'

undo_uinput() {
  undo "Simulated keys and mouse (after a restart):" "sudo rm -f $RULE_FILE /etc/modules-load.d/uinput.conf"
}
undo_input() { undo "The group input (after logging in again):" "sudo gpasswd -d $(id -un) input"; }

# Kernel modules and device rules belong to the system around a container such as distrobox or toolbox.
in_container() { # what is skipped
  local file
  for file in /run/.containerenv /.dockerenv /run/systemd/container /run/host/container-manager; do
    [[ -e "$FAKE$file" ]] || continue
    say "  This is a container. Kernel modules and device rules belong to the system around it: run"
    say "  $SELF --optional there."
    skipped "$1: not possible in a container"
    return 0
  done
  return 1
}

step_uinput() {
  local rule="$SEAT_RULE" who="whoever sits at this computer"
  STEP="allowing /dev/uinput"
  title "Simulated keys and mouse, for macros and for pasting"
  if [[ -r "$FAKE/dev/uinput" && -w "$FAKE/dev/uinput" ]]; then
    say "  You can use /dev/uinput already."
    [[ ! -e "$FAKE$RULE_FILE" ]] || undo_uinput
    return
  fi
  if in_container "/dev/uinput, for macros and pasting"; then return; fi
  if [[ ! -d "$FAKE/run/systemd/seats" ]]; then
    # Without systemd-logind or elogind, nothing gives a device to the person at the seat.
    rule="$GROUP_RULE"
    who="the group input (the next step adds you to it)"
  fi
  say "  Macros press keys through /dev/uinput, and so does pasting an emoji or an entry of the clipboard"
  say "  history into the app in front. Without it, those are only copied."
  say "  This adds a udev rule that gives the device to $who."
  say "  Every program that you run can then press keys and move the mouse."
  say "  The file $RULE_FILE:"
  say "    $rule"
  if ! ask "Add this rule?" n; then
    skipped "/dev/uinput: macros cannot press keys, and emojis are copied, not pasted"
    return
  fi
  if ! system_file "$RULE_FILE" "$rule"; then
    skipped "/dev/uinput: $RULE_FILE has other content"
    return
  fi
  undo_uinput
  run sudo udevadm control --reload
  # Not /dev/uinput: that is there before the module is, and udev knows no device behind it then.
  if [[ ! -e "$FAKE/sys/class/misc/uinput" ]]; then
    say "  The kernel module uinput is not loaded. It is loaded now and at every start."
    system_file /etc/modules-load.d/uinput.conf uinput || true
    run sudo modprobe uinput
  fi
  run sudo udevadm trigger --action=add /dev/uinput
}

step_input() {
  local user goal lost
  user="$(id -un)"
  goal="for radial menus over games"
  lost="a game that locked the pointer still sees the mouse behind a radial menu"
  # Only there the deck knows when the screen is locked, and reads the keyboard for a fix.
  case ":${XDG_CURRENT_DESKTOP:-}:" in
    *:KDE:*)
      goal="$goal and for fixing what you just typed"
      lost="$lost, and only selected text can be fixed"
      ;;
  esac
  STEP="adding you to the group input"
  title "The group input, $goal"
  case " $(id -nG "$user") " in
    *" input "*)
      say "  You are in it already. If it is new, log out and in again."
      undo_input
      return
      ;;
  esac
  if [[ "$DRY" == no ]] && ! getent group input >/dev/null; then
    say "  This system has no group called input."
    skipped "the group input: there is none"
    return
  fi
  say "  With it, an open radial menu keeps the mouse from a game that has locked the pointer. On KDE"
  say "  Plasma, fixing what you just typed in the wrong keyboard layout needs it, too, and is off until you"
  say "  switch it on in the settings. On other desktops that does not work yet. Selected text needs no group."
  say "  CAREFUL: every program that you run can then read everything typed on the keyboard, passwords"
  say "  included. It applies after you log out and in again."
  if ask "Add $user to the group input?" n; then
    run sudo usermod -aG input "$user"
    undo_input
    note "Log out and in again, so that the group input applies."
  else
    skipped "the group input: $lost"
  fi
}

CAMERA_OPTIONS=/etc/modprobe.d/v4l2loopback.conf
CAMERA_LOAD=/etc/modules-load.d/v4l2loopback.conf

undo_camera() { # the files of this script
  undo "The virtual camera, if nothing else uses v4l2loopback:" "sudo modprobe -r v4l2loopback${1:+; sudo rm -f $*}"
}

# The files that an earlier run wrote. The second one has nothing in it that tells who wrote it.
camera_files() {
  local files=""
  if grep -qs 'card_label="Rizzy Deck Camera"' "$FAKE$CAMERA_OPTIONS"; then files="$CAMERA_OPTIONS"; fi
  if [[ "$(cat "$FAKE$CAMERA_LOAD" 2>/dev/null || true)" == v4l2loopback ]]; then
    files="$files${files:+ }$CAMERA_LOAD"
  fi
  printf '%s' "$files"
}

# The packages of the module for the running kernel; empty if this script cannot tell.
camera_packages() {
  local release base
  release="$(uname -r)"
  case "$FAMILY" in
    arch)
      base="$(cat "$FAKE/usr/lib/modules/$release/pkgbase" 2>/dev/null || true)"
      [[ -z "$base" ]] || echo v4l2loopback-dkms "$base-headers"
      ;;
    debian) echo v4l2loopback-dkms "linux-headers-$release" ;;
    fedora) if fusion; then echo akmod-v4l2loopback "kernel-devel-$release"; fi ;;
    suse) echo v4l2loopback-kmp-default ;;
  esac
}

step_camera() {
  local packages="" number=10 options others loads files
  STEP="setting up the virtual camera"
  title "The virtual camera, for calls and browsers"
  if [[ -d "$FAKE/sys/module/v4l2loopback" ]]; then
    say "  The kernel module v4l2loopback is loaded already and is left as it is. The Diagnostics page of"
    say "  the app says if it lacks something."
    return
  fi
  if in_container "the virtual camera's kernel module"; then return; fi
  say "  It shows what the recorder makes as a camera called \"Rizzy Deck Camera\". The kernel module"
  say "  v4l2loopback is for that. Without it a camera of PipeWire is used, which fewer programs see."
  if ! grep -qs '/v4l2loopback\.ko' "$FAKE/lib/modules/$(uname -r)/modules.dep"; then
    # shellcheck disable=SC2046 # a list of names
    packages="$(missing_packages $(camera_packages))"
    if [[ "$FAMILY" == fedora ]] && ! fusion; then
      say "  On Fedora it comes from RPM Fusion, which is not set up here. Add its free repository, then"
      say "  run this again: https://rpmfusion.org/Configuration"
      skipped "the virtual camera: needs RPM Fusion"
      return
    elif [[ -z "$packages" ]]; then
      say "  The module is not there for the running kernel $(uname -r). If the kernel was updated, restart"
      say "  the computer and run this again."
      skipped "the virtual camera: no module for the running kernel"
      return
    fi
    say "  It installs: $packages"
  fi
  others="$(grep -ls v4l2loopback "$FAKE"/etc/modprobe.d/*.conf 2>/dev/null || true)"
  loads="$(grep -lsx v4l2loopback "$FAKE"/etc/modules-load.d/*.conf 2>/dev/null || true)"
  files="$(camera_files)"
  while [[ -e "$FAKE/dev/video$number" ]]; do number=$((number + 1)); done
  options="devices=1 video_nr=$number card_label=\"Rizzy Deck Camera\" exclusive_caps=1"
  if [[ -n "$others" ]]; then
    # shellcheck disable=SC2086 # one line for all of them
    say "  Options for the module are there already and stay:" $others
  else
    say "  It adds a file with the options:"
    say "    $CAMERA_OPTIONS: options v4l2loopback $options"
  fi
  if [[ -n "$loads" ]]; then
    # shellcheck disable=SC2086 # one line for all of them
    say "  It is loaded at every start already, by:" $loads
  else
    say "  It adds a file that loads the module at every start:"
    say "    $CAMERA_LOAD: v4l2loopback"
  fi
  say "  With Secure Boot, a module that was built here has to be signed with a key that you enroll."
  if ! ask "Set up the virtual camera with this kernel module?" n; then
    skipped "the virtual camera's kernel module: fewer programs see the camera"
    return
  fi
  if [[ -n "$packages" ]]; then
    # shellcheck disable=SC2086 # a list of names
    install_packages $packages
    # shellcheck disable=SC2086 # a list of names
    undo "The camera's packages:" "$(removal $packages)"
    # Otherwise RPM Fusion's modules are built at the next start.
    [[ "$FAMILY" != fedora ]] || run sudo akmods
  fi
  [[ -n "$others" ]] || files="$files $CAMERA_OPTIONS"
  if [[ -z "$loads" && ! -e "$FAKE$CAMERA_LOAD" ]]; then files="$files $CAMERA_LOAD"; fi
  # shellcheck disable=SC2086 # a list of names
  undo_camera $files
  if [[ -z "$others" ]]; then
    system_file "$CAMERA_OPTIONS" "options v4l2loopback $options" || note "$CAMERA_OPTIONS was left as it is."
  fi
  if [[ -z "$loads" ]]; then
    system_file "$CAMERA_LOAD" v4l2loopback ||
      note "$CAMERA_LOAD was left as it is, so the camera may be gone after a restart."
  fi
  run sudo modprobe v4l2loopback
}

desktop_notes() {
  case ":${XDG_CURRENT_DESKTOP:-}:" in
    *:KDE:*) note "KDE has Meta+V and Meta+. for itself. To give them to the clipboard history and the emoji picker, free them in System Settings > Keyboard > Shortcuts." ;;
    *:GNOME:*) note "On GNOME the tray icon needs the extension AppIndicator, and the clipboard history does not work on Wayland." ;;
  esac
}

step_brew_cask() { # cask, title, what it is for, question, where it puts something
  STEP="installing $1"
  title "$2"
  # It can also be from the project's own download, over which Homebrew does not install.
  if [[ -e "$FAKE$5" || -e "$HOME$5" ]] || [[ -z "$(missing_packages "$1")" ]]; then
    say "  It is there already."
    return
  fi
  say "  $3"
  if ! has_brew; then
    needs_brew "$2"
  elif ask "$4" n; then
    if try brew install --cask "$1"; then
      undo "$2:" "brew uninstall --cask $1"
    else
      say "  That did not work; see the message above. The other steps go on."
      skipped "$2: Homebrew could not install it"
    fi
  else
    skipped "$2"
  fi
}

step_permissions() {
  local anchor
  STEP="the permissions of macOS"
  title "Permissions, which only you can give in System Settings > Privacy & Security"
  say "  Install and start the app first: a permission belongs to its place and signature. macOS asks for"
  say "  each when a feature first needs it."
  say "  - Microphone: the mixer and the recorder. Camera: cameras in scenes. The app is on these two pages"
  say "    only after it has asked, and they cannot be allowed before"
  say "  - Screen & System Audio Recording: displays and windows (after a restart of the app), and the"
  say "    sound of applications"
  say "  - Accessibility: macros, radial menus, pasting into the app in front"
  say "  - Input Monitoring: shortcuts with mouse buttons, media keys or a lone modifier, and recording"
  say "    macros (after a restart of the app)"
  say "  On the last three pages, the app can also be added with the + button."
  if ! ask "Open the last three pages one after the other now?" n; then
    skipped "opening the pages for permissions; the app has buttons for them, too"
    return
  fi
  for anchor in Privacy_ScreenCapture Privacy_Accessibility Privacy_ListenEvent; do
    run open "x-apple.systempreferences:com.apple.preference.security?$anchor"
    [[ "$DRY" == yes ]] || ask "Go on to the next page?" y || break
  done
}

do_optional() {
  say
  say "The optional steps follow. Each is asked about on its own, and Rizzy Deck starts without them."
  if [[ "$OS" == linux ]]; then
    step_desktop
    check_graphics
    step_ffmpeg
    step_ocr
    step_uinput
    step_input
    step_camera
    desktop_notes
  else
    find_brew
    step_ffmpeg
    step_ocr
    step_brew_cask blackhole-2ch "BlackHole, a virtual microphone" \
      "Calls hear effects and sounds through this audio driver. It asks for your password." \
      "Install the audio driver BlackHole?" /Library/Audio/Plug-Ins/HAL/BlackHole2ch.driver
    step_brew_cask obs "OBS Studio, for the virtual camera" \
      "The virtual camera uses the one of OBS: start it there once, allow it, and stop it again." \
      "Install OBS Studio?" /Applications/OBS.app
    step_permissions
    if [[ -z "${SIGN_IDENTITY:-}" ]]; then
      note "The app is signed for this Mac only, and macOS asks for every permission again after each new build. docs/macos.md tells how SIGN_IDENTITY avoids that."
    fi
  fi
  OPTIONAL=no
}

# ---------------------------------------------------------------- the whole

while [[ $# -gt 0 ]]; do
  case "$1" in
    --deps) DEPS=yes ;;
    --build) BUILD=yes ;;
    --install) INSTALL=yes ;;
    --optional) OPTIONAL=yes ;;
    --yes | -y) YES=yes ;;
    --dry-run) DRY=yes ;;
    --debug) DEBUG=yes PROFILE=debug ;;
    --binary)
      if [[ $# -lt 2 || -z "$2" ]]; then
        echo "error: --binary needs the path of a program" >&2
        exit 2
      fi
      BINARY="$2"
      shift
      ;;
    --uninstall) UNINSTALL=yes ;;
    --help | -h)
      usage
      exit 0
      ;;
    *)
      echo "error: unknown option $1; see $SELF --help" >&2
      exit 2
      ;;
  esac
  shift
done
if [[ -n "$FAKE" && "$DRY" == no ]]; then
  echo "error: RIZZY_DECK_SETUP_ROOT is for tests and needs --dry-run" >&2
  exit 2
fi
if [[ "$DRY" == no && "$(id -u)" == 0 ]]; then
  echo "error: run this as your own user. It asks for root where a command needs it." >&2
  exit 1
fi
if [[ -n "$BINARY" && "$BUILD$DEBUG$UNINSTALL" != nonono ]]; then
  echo "error: --binary goes without --build, --debug and --uninstall" >&2
  exit 2
fi
case "$DEPS$BUILD$INSTALL$OPTIONAL" in
  nononono)
    DEPS=yes INSTALL=yes OPTIONAL=yes
    [[ -n "$BINARY" ]] || BUILD=yes
    ;;
  *)
    if [[ "$UNINSTALL" == yes ]]; then
      echo "error: --uninstall goes alone" >&2
      exit 2
    fi
    ;;
esac

# Before anything is installed for it.
if [[ -n "$BINARY" ]]; then
  if [[ "$(uname -s)" == Darwin ]]; then
    if [[ ! -x "$BINARY/Contents/MacOS/rizzy-deck" ]]; then
      echo "error: $BINARY is not the app: it has no program in Contents/MacOS/rizzy-deck" >&2
      exit 2
    fi
  elif [[ ! -f "$BINARY" ]]; then
    echo "error: there is no file $BINARY" >&2
    exit 2
  elif [[ ! -x "$BINARY" ]]; then
    echo "error: $BINARY is not executable. If it is the program: chmod +x $(quoted "$BINARY")" >&2
    exit 2
  fi
  # Without cd: CDPATH would lead it elsewhere, and a name may start with a dash.
  case "$BINARY" in /*) ;; *) BINARY="$PWD/$BINARY" ;; esac
  # An app on macOS is a folder, and may be given with its slash.
  BINARY="${BINARY%/}"
fi

# For what fails without going through "run".
trap '[[ $? == 0 ]] || stop "Something unexpected failed; see the message above."' EXIT

cd "$ROOT"
PREFIX="${PREFIX:-$HOME/.local}"
detect
if [[ "$OS" == macos ]]; then
  # The oldest macOS that has everything the program links to.
  version="${SYSTEM#macOS }"
  major="${version%%.*}"
  minor="${version#*.}"
  minor="${minor%%.*}"
  if [[ "$major" -lt 14 || ("$major" -eq 14 && "$minor" -lt 2) ]]; then
    trap - EXIT
    echo "error: Rizzy Deck needs macOS 14.2 or later, and this is $version" >&2
    exit 1
  fi
fi

say "Rizzy Deck setup on $SYSTEM"
[[ "$DRY" == no ]] || say "Dry run: nothing is changed. Commands are printed after a \$."
[[ "$UNINSTALL" == no ]] || do_uninstall

if [[ -z "$FAMILY" && "$DEPS$OPTIONAL" != nono ]]; then
  say
  say "Nothing was done: $UNKNOWN."
  print_needs
  trap - EXIT
  exit 1
fi

say
say "Plan"
if [[ "$DEPS" == yes ]]; then
  look_for_deps
  plan_deps
fi
if [[ "$BUILD" == yes ]]; then
  look_for_rust
  if knows_target_dir; then
    say "  Build      a $PROFILE build in $(target_dir)"
  else
    say "  Build      a $PROFILE build in cargo's target directory"
  fi
  say "             This takes several minutes and several GB of disk."
fi
[[ -z "$BINARY" ]] || say "  Build      none: the ready program $BINARY is taken"
if [[ "$INSTALL" == yes ]]; then
  if [[ "$OS" == macos ]]; then
    say "  Install    $(app_path)"
  else
    say "  Install    into $PREFIX: the program, its launcher entry, its icon and licenses"
  fi
fi
[[ "$OPTIONAL" == no ]] || say "  Optional   extra programs and permissions, asked one by one"
say
ask "Go on?" y || exit 0

INSTALLED="$INSTALL"
if [[ "$DEPS" == yes ]]; then
  if [[ -n "$BINARY" ]]; then do_run_deps; else do_deps; fi
fi
[[ "$BUILD" == no ]] || do_build
[[ "$INSTALL" == no ]] || do_install
[[ "$OPTIONAL" == no ]] || do_optional

if [[ "$DRY" == yes ]]; then
  title "End of the dry run; nothing was changed"
else
  title "Done"
fi
if [[ "$INSTALLED" == yes && "$STARTS" == no ]]; then
  say "The program was installed, but does not start on this system."
  say "To remove it: $SELF --uninstall"
elif [[ "$INSTALLED" == yes ]]; then
  if [[ "$OS" == macos ]]; then
    say "Start it from the Finder or with: open $(quoted "$(app_path)")"
  else
    say "Start it as \"Rizzy Deck\" from the application menu, or with: $PREFIX/bin/rizzy-deck"
    say "If it was running, quit it first; the new build runs after the next start."
    case ":$PATH:" in
      *":$PREFIX/bin:"*) ;;
      *) say "$PREFIX/bin is not in your PATH, so the plain command rizzy-deck is not found in a terminal." ;;
    esac
  fi
  say "Its Diagnostics page shows what works on this computer and what is missing."
  say "To remove it: $SELF --uninstall"
fi
finish_lists
