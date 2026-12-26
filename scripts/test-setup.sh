#!/usr/bin/env bash
# Tests scripts/setup.sh without changing the system. Runs on Linux.
#
#   scripts/test-setup.sh
#
# The scripts run with a PATH of their own: links to harmless tools such as sed, and stand-ins for
# everything else, which write down how they were called. The real sudo, package managers, cargo and
# rustup cannot be reached. A pretended /etc, /dev and /sys come through RIZZY_DECK_SETUP_ROOT.
# Installing is tested with a made-up program and a temporary PREFIX and HOME.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
BASH_PATH="$(command -v bash)"
CHANNEL="$(sed -n 's/^channel *= *"\(.*\)".*/\1/p' "$ROOT/rust-toolchain.toml")"
LOG="$WORK/log"
BIN="$WORK/bin"
SYS="$WORK/root"
OUT="$WORK/out"
FAILED=0
CHECKS=0
CASE=""
mkdir "$BIN"

for tool in bash env sed grep head tr cat dirname mkdir rm rmdir mktemp cmp install mv chmod sleep; do
  ln -s "$(command -v "$tool")" "$BIN/$tool"
done

stand_in() { # name, lines of its script
  printf '#!%s\nprintf "%%s\\n" "%s $*" >>"%s"\n%s\n' "$BASH_PATH" "$1" "$LOG" "$2" >"$BIN/$1"
  chmod +x "$BIN/$1"
}

# What changes something. In a dry run none of these may be called, except with a question.
CHANGERS=" sudo pacman apt-get dnf zypper brew cargo curl sh rustup systemctl modprobe udevadm usermod \
tee xcode-select open ditto codesign xcrun "
QUESTIONS='^(pacman -T |brew list |rustup toolchain list|systemctl --user is-active|xcode-select -p)'

installed() { # yes or no: whether every package and tool is there
  local code=1 tool groups=tester
  if [[ "$1" == yes ]]; then
    code=0
    groups="tester input"
  fi
  for tool in $CHANGERS; do stand_in "$tool" "exit 0"; done
  stand_in pacman "exit $code"
  stand_in rpm "exit $code"
  stand_in apt-cache "exit 0"
  stand_in dpkg-query "[[ $code == 1 ]] || printf installed; exit $code"
  stand_in brew "[[ \$1 != list ]] || exit $code"
  stand_in xcode-select "[[ \$1 != -p ]] || exit $code"
  stand_in systemctl "[[ \$2 != is-active ]] || exit $code"
  stand_in uname "[[ \$1 == -r ]] && echo 6.1.0-test || echo Linux"
  stand_in id "case \$1 in -u) echo 1000 ;; -un) echo tester ;; *) echo $groups ;; esac"
  stand_in getent "exit 0"
  rm -f "$BIN/ffmpeg" "$BIN/rustup" "$BIN/fc-list" "$BIN/sw_vers"
  if [[ "$1" == yes ]]; then
    stand_in rustup "echo $CHANNEL-x86_64-unknown-linux-gnu"
    stand_in fc-list "echo Emoji"
    stand_in ffmpeg "[[ \$1 == -version ]] && echo 'ffmpeg version n8.1 Copyright' || echo libx264"
  fi
}

system() { # lines of /etc/os-release
  rm -rf "$SYS"
  mkdir -p "$SYS/etc" "$SYS/dev" "$SYS/run/systemd/seats"
  printf '%s\n' "$@" >"$SYS/etc/os-release"
}

problem() {
  FAILED=$((FAILED + 1))
  echo "FAILED: $CASE: $*"
}

# Runs the script; the output is in $OUT and the exit code in $CODE.
setup() {
  : >"$LOG"
  rm -rf "${WORK:?}/home"
  mkdir "$WORK/home"
  CODE=0
  env -i PATH="$BIN" HOME="$WORK/home" RIZZY_DECK_SETUP_ROOT="$SYS" LANG=uk_UA.UTF-8 \
    XDG_CURRENT_DESKTOP="${DESKTOP:-}" "$BASH_PATH" "$ROOT/scripts/setup.sh" "$@" \
    >"$OUT" 2>&1 </dev/null || CODE=$?
}

expect() { # text that has to be in the output
  local text
  for text in "$@"; do
    CHECKS=$((CHECKS + 1))
    grep -qF -- "$text" "$OUT" || problem "no \"$text\" in the output"
  done
}

refute() {
  local text
  for text in "$@"; do
    CHECKS=$((CHECKS + 1))
    if grep -qF -- "$text" "$OUT"; then problem "\"$text\" is in the output"; fi
  done
}

expect_code() {
  CHECKS=$((CHECKS + 1))
  [[ "$CODE" == "$1" ]] || problem "ended with $CODE and not $1: $(tail -n 3 "$OUT")"
}

expect_no_changes() {
  local line
  CHECKS=$((CHECKS + 1))
  while IFS= read -r line; do
    [[ "$CHANGERS" == *" ${line%% *} "* ]] || continue
    [[ "$line" =~ $QUESTIONS ]] || problem "a dry run called: $line"
  done <"$LOG"
  [[ -z "$(ls -A "$WORK/home")" ]] || problem "a dry run wrote into the home folder"
}

# ---------------------------------------------------------------- dry runs on every distribution

distribution() { # case, package command, then other texts
  CASE="$1"
  installed no
  setup --dry-run
  expect_code 0
  expect "$ $2" "${@:3}" "https://sh.rustup.rs | sh" \
    "$ rustup toolchain install $CHANNEL --profile minimal" \
    "$ cargo build --release --locked -p rizzy-deck" "$ packaging/linux/install.sh " \
    "/etc/udev/rules.d/60-rizzy-deck-uinput.rules" 'TAG+="uaccess"' \
    "$ sudo usermod -aG input tester" "$ sudo modprobe v4l2loopback" \
    "sudo gpasswd -d tester input" "nothing was changed"
  expect_no_changes
}

DESKTOP=KDE
system 'NAME="Arch Linux"' ID=arch
mkdir -p "$SYS/usr/lib/modules/6.1.0-test"
echo linux-lts >"$SYS/usr/lib/modules/6.1.0-test/pkgbase"
distribution "Arch" "sudo pacman -S --needed base-devel" libxkbcommon-x11 tesseract-data-ukr \
  linux-lts-headers "$ sudo pacman -S --needed ffmpeg" xdg-desktop-portal-kde

system 'PRETTY_NAME="CachyOS"' ID=cachyos ID_LIKE=arch
mkdir -p "$SYS/usr/lib/modules/6.1.0-test"
echo linux-cachyos >"$SYS/usr/lib/modules/6.1.0-test/pkgbase"
distribution "CachyOS, like Arch" "sudo pacman -S --needed" clang linux-cachyos-headers

DESKTOP=ubuntu:GNOME
system 'PRETTY_NAME="Debian GNU/Linux 12"' ID=debian VERSION_CODENAME=bookworm
distribution "Debian 12" "sudo apt-get install build-essential" libfontconfig-dev \
  tesseract-ocr-ukr linux-headers-6.1.0-test "$ sudo apt-get update" xdg-desktop-portal-gnome

system 'PRETTY_NAME="Ubuntu 24.04 LTS"' ID=ubuntu ID_LIKE=debian VERSION_CODENAME=noble \
  UBUNTU_CODENAME=noble
distribution "Ubuntu 24.04" "sudo apt-get install build-essential" libpipewire-0.3-dev

system 'PRETTY_NAME="Linux Mint 22"' ID=linuxmint 'ID_LIKE="ubuntu debian"' UBUNTU_CODENAME=noble
distribution "Mint, like Ubuntu" "sudo apt-get install build-essential" libxcb1-dev

DESKTOP=KDE
system 'PRETTY_NAME="Fedora Linux 44"' ID=fedora VERSION_ID=44
CASE="Fedora without RPM Fusion"
installed no
setup --dry-run
expect_code 0
expect "$ sudo dnf install gcc gcc-c++" fontconfig-devel tesseract-langpack-ukr \
  "$ sudo dnf install ffmpeg-free" "https://rpmfusion.org/Configuration"
refute "akmod-v4l2loopback" "$ sudo modprobe v4l2loopback"
expect_no_changes

CASE="Fedora with RPM Fusion"
stand_in rpm '[[ "$*" == "-q rpmfusion-free-release" ]]'
setup --dry-run --optional
expect "$ sudo dnf install ffmpeg" "akmod-v4l2loopback kernel-devel-6.1.0-test" "$ sudo akmods"
refute "cargo build" "pipewire-devel" "ffmpeg-free"
expect_no_changes

system 'PRETTY_NAME="openSUSE Tumbleweed"' ID=opensuse-tumbleweed 'ID_LIKE="opensuse suse"'
distribution "Tumbleweed" "sudo zypper install gcc gcc-c++" alsa-devel v4l2loopback-kmp-default \
  tesseract-ocr-traineddata-ukr "$ sudo zypper install ffmpeg" xdg-desktop-portal-kde6
refute ffmpeg-7

system 'PRETTY_NAME="openSUSE Leap 16.0"' ID=opensuse-leap 'ID_LIKE="suse opensuse"'
distribution "Leap" "sudo zypper install gcc gcc-c++" "$ sudo zypper install ffmpeg-7"

# ---------------------------------------------------------------- nothing left to do

for id in arch debian fedora opensuse-tumbleweed; do
  CASE="everything is there on $id"
  system "ID=$id"
  mkdir -p "$SYS/sys/module/v4l2loopback" "$SYS/usr/share/vulkan/icd.d"
  : >"$SYS/dev/uinput"
  : >"$SYS/usr/share/vulkan/icd.d/some.json"
  installed yes
  # Fedora's own ffmpeg-free would be offered for a swap.
  [[ "$id" != fedora ]] || stand_in rpm '[[ "$*" != *ffmpeg-free ]]'
  setup --dry-run --deps --optional
  expect_code 0
  expect "the packages are there" "Rust $CHANNEL is there" "use /dev/uinput already" \
    "in it already" "loaded already"
  refute "  $ "
  expect_no_changes
done

# ---------------------------------------------------------------- files that are there already

CASE="files of others are left alone"
system ID=debian
installed no
mkdir -p "$SYS/etc/udev/rules.d" "$SYS/etc/modprobe.d"
echo "something else" >"$SYS/etc/udev/rules.d/60-rizzy-deck-uinput.rules"
echo "options v4l2loopback video_nr=3" >"$SYS/etc/modprobe.d/obs.conf"
setup --dry-run --optional
expect "is there with other content" "obs.conf" "$ sudo modprobe v4l2loopback"
refute "| sudo tee /etc/udev" "| sudo tee /etc/modprobe.d"

CASE="the rule is there, the access is not"
printf '%s\n' 'KERNEL=="uinput", SUBSYSTEM=="misc", OPTIONS+="static_node=uinput", TAG+="uaccess"' \
  >"$SYS/etc/udev/rules.d/60-rizzy-deck-uinput.rules"
setup --dry-run --optional
expect "60-rizzy-deck-uinput.rules is there already" "$ sudo udevadm trigger"
refute "| sudo tee /etc/udev"

CASE="no systemd-logind"
system ID=debian
rm -r "$SYS/run/systemd"
setup --dry-run --optional
expect 'GROUP="input", MODE="0660"'
refute uaccess

CASE="a camera number that is free"
system ID=debian
: >"$SYS/dev/video10"
setup --dry-run --optional
expect "video_nr=11"

# ---------------------------------------------------------------- systems it does not know

unknown() { # case, lines of os-release
  CASE="$1"
  shift
  system "$@"
  [[ "$CASE" != *ostree* ]] || : >"$SYS/run/ostree-booted"
  installed no
  setup --dry-run
  expect_code 1
  expect "Nothing was done" "fontconfig" "scripts/setup.sh --build --install"
  refute "$ sudo" "$ cargo"
  expect_no_changes
}
unknown "NixOS" ID=nixos
unknown "Alpine" ID=alpine
unknown "Rocky, which names Fedora" ID=rocky 'ID_LIKE="rhel centos fedora"'
unknown "SteamOS, which names Arch" ID=steamos ID_LIKE=arch
unknown "Ubuntu 22.04, too old" ID=ubuntu ID_LIKE=debian UBUNTU_CODENAME=jammy
unknown "Silverblue with ostree" ID=fedora VARIANT_ID=silverblue

CASE="a missing os-release file"
rm "$SYS/etc/os-release"
setup --dry-run
expect_code 1
expect "an unknown Linux"

CASE="an unknown system can still build"
system ID=void
setup --dry-run --build --install
expect_code 0
expect "$ cargo build --release"

# ---------------------------------------------------------------- macOS

macos() { # version
  stand_in uname "[[ \$1 == -r ]] && echo 24 || echo Darwin"
  stand_in sw_vers "echo $1"
}
CASE="macOS with nothing"
system
installed no
macos 14.2
setup --dry-run
expect_code 0
expect "$ xcode-select --install" "$ scripts/bundle-macos.sh" "$ ditto " \
  "Applications/Rizzy Deck.app" "$ brew install ffmpeg" "$ brew install tesseract tesseract-lang" \
  "$ brew install --cask blackhole-2ch" "Privacy_ListenEvent" "Accessibility"
refute "sudo" "/dev/uinput"
expect_no_changes

CASE="macOS without Homebrew"
rm "$BIN/brew"
setup --dry-run --debug
expect "https://brew.sh" "$ scripts/bundle-macos.sh --debug"
refute "$ brew"

CASE="macOS that is too old"
macos 14.1.2
setup --dry-run
expect_code 1
expect "needs macOS 14.2"

# ---------------------------------------------------------------- options

CASE="a debug build"
system ID=debian
installed yes
setup --dry-run --build --install --debug
expect "$ cargo build --locked -p rizzy-deck" "target/debug/rizzy-deck"
refute "--release"

CASE="an option that does not exist"
setup --dry-run --nonsense
expect_code 2
CASE="a pretended system without a dry run"
setup --deps
expect_code 2
CASE="help"
setup --help
expect_code 0
expect "--uninstall" "SIGN_IDENTITY"
refute "bash 3.2" "set -euo"

# ---------------------------------------------------------------- answers, with stand-ins for commands

# On the real system from here on, which the stand-ins cannot change.
SYS=""
if grep -qsE '^ID(_LIKE)?=.*(arch|debian|fedora|suse)' /etc/os-release; then
  installed no
  CASE="--yes takes no for groups, rules and modules"
  setup --optional --yes
  expect_code 0
  CHECKS=$((CHECKS + 1))
  if grep -E "usermod|modprobe|udevadm|/etc/" "$LOG"; then problem "--yes changed the system"; fi

  CASE="no answer is a no"
  setup --deps
  expect_code 0
  expect "(no answer: no)"
  CHECKS=$((CHECKS + 1))
  if grep -q sudo "$LOG"; then problem "sudo ran without an answer"; fi

  CASE="a failure stops and says how to go on"
  stand_in sudo "exit 7"
  setup --deps --build --yes
  expect_code 1
  expect "This command failed: sudo" "To go on from here: scripts/setup.sh --deps --build"
  refute "$ cargo build"
else
  echo "The answers were not tested: this distribution is not one that setup.sh knows."
fi

# ---------------------------------------------------------------- installing into a temporary folder

CASE="installing"
installed yes
mkdir -p "$WORK/target/release"
printf '#!%s\necho pretended\n' "$BASH_PATH" >"$WORK/target/release/rizzy-deck"
chmod +x "$WORK/target/release/rizzy-deck"
place() {
  CODE=0
  env -i PATH="$BIN" HOME="$WORK/person" PREFIX="$WORK/prefix dir" CARGO_TARGET_DIR="$WORK/target" \
    "$BASH_PATH" "$ROOT/scripts/setup.sh" "$@" >"$OUT" 2>&1 </dev/null || CODE=$?
}
mkdir -p "$WORK/person/.config/rizzy-deck"
echo mine >"$WORK/person/.config/rizzy-deck/settings.toml"
place --install --yes
expect_code 0
expect "Installed." "is not in your PATH"
CHECKS=$((CHECKS + 2))
[[ "$("$WORK/prefix dir/bin/rizzy-deck")" == pretended ]] || problem "the program is not there"
grep -qF "Exec=\"$WORK/prefix dir/bin/rizzy-deck\"" \
  "$WORK/prefix dir/share/applications/rizzy-deck.desktop" || problem "the entry has another program"
CASE="installing twice"
place --install --yes
expect_code 0
expect "nothing was changed"
CASE="removing"
place --uninstall --yes
expect_code 0
expect "$WORK/person/.config/rizzy-deck"
CHECKS=$((CHECKS + 2))
[[ -z "$(find "$WORK/prefix dir" -type f)" ]] || problem "files were left behind"
[[ "$(cat "$WORK/person/.config/rizzy-deck/settings.toml")" == mine ]] || problem "the settings are gone"
CASE="removing twice"
place --uninstall --yes
expect_code 0
expect "nothing to remove"
CASE="installing without a build"
rm "$WORK/target/release/rizzy-deck"
place --install --yes
expect_code 1
expect "There is no program at"

# ---------------------------------------------------------------- the scripts themselves

CASE="syntax"
for script in "$ROOT"/scripts/*.sh "$ROOT/packaging/linux/install.sh"; do
  CHECKS=$((CHECKS + 1))
  "$BASH_PATH" -n "$script" || problem "$script"
done
if command -v pwsh >/dev/null; then
  for script in scripts/setup.ps1 packaging/windows/build.ps1; do
    CHECKS=$((CHECKS + 1))
    # shellcheck disable=SC2016 # for PowerShell
    SCRIPT="$ROOT/$script" pwsh -NoProfile -Command '$e = $null
      [void][Management.Automation.Language.Parser]::ParseFile($env:SCRIPT, [ref]$null, [ref]$e)
      $e; exit $e.Count' || problem "$script"
  done
else
  echo "The PowerShell scripts were NOT checked: there is no pwsh here."
fi

if [[ $FAILED -gt 0 ]]; then
  echo "$FAILED of $CHECKS checks failed"
  exit 1
fi
echo "All $CHECKS checks passed"
