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

for tool in bash env sed grep head tr cat dirname mkdir rm rmdir mktemp basename cmp cp cut install mv chmod sleep sha256sum; do
  ln -s "$(command -v "$tool")" "$BIN/$tool"
done

stand_in() { # name, lines of its script
  printf '#!%s\nprintf "%%s\\n" "%s $*" >>"%s"\n%s\n' "$BASH_PATH" "$1" "$LOG" "$2" >"$BIN/$1"
  chmod +x "$BIN/$1"
}

# What changes something. In a dry run none of these may be called, except with a question.
CHANGERS=" sudo pacman apt-get dnf zypper brew cargo curl sh rustup systemctl modprobe udevadm usermod \
tee xcode-select open ditto codesign xcrun "
QUESTIONS='^(pacman -T |brew list |rustup (toolchain|target) list|systemctl --user (is-active|show-environment)|xcode-select -p)'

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
  rm -f "$BIN/ffmpeg" "$BIN/rustup" "$BIN/fc-list" "$BIN/sw_vers" "$BIN/sysctl" "$BIN/tesseract"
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
    >"$OUT" 2>&1 <"${ANSWERS:-/dev/null}" || CODE=$?
}

called() { # a command line that has to have run
  CHECKS=$((CHECKS + 1))
  grep -qxF -- "$1" "$LOG" || problem "did not run: $1"
}

not_called() {
  CHECKS=$((CHECKS + 1))
  if grep -qF -- "$1" "$LOG"; then problem "ran: $1"; fi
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
    "$ cargo build --release --locked -p rizzy-deck" "$ scripts/make-notices.py " "$ packaging/linux/install.sh " \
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
expect "$ sudo dnf install --allowerasing ffmpeg" "akmod-v4l2loopback kernel-devel-6.1.0-test" "$ sudo akmods"
refute "cargo build" "pipewire-devel" "ffmpeg-free"
expect_no_changes
setup --dry-run --optional --yes
expect "$ sudo dnf install -y --allowerasing ffmpeg"

CASE="Fedora with RPM Fusion and ffmpeg-free"
installed yes
setup --dry-run --optional
expect "$ sudo dnf swap ffmpeg-free ffmpeg --allowerasing"
setup --dry-run --optional --yes
expect "$ sudo dnf swap -y ffmpeg-free ffmpeg --allowerasing"
expect_no_changes

system 'PRETTY_NAME="openSUSE Tumbleweed"' ID=opensuse-tumbleweed 'ID_LIKE="opensuse suse"' \
  VERSION_ID=20261220
distribution "Tumbleweed" "sudo zypper install gcc gcc-c++" alsa-devel v4l2loopback-kmp-default \
  tesseract-ocr-traineddata-ukr "$ sudo zypper install ffmpeg" xdg-desktop-portal-kde6
refute ffmpeg-7

system 'PRETTY_NAME="openSUSE Leap 16.0"' ID=opensuse-leap 'ID_LIKE="suse opensuse"' VERSION_ID=16.0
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

CASE="the node of uinput is there, its module is not loaded"
system ID=debian
: >"$SYS/dev/uinput"
chmod 000 "$SYS/dev/uinput"
setup --dry-run --optional
expect "| sudo tee /etc/modules-load.d/uinput.conf" "$ sudo modprobe uinput" \
  "$ sudo udevadm trigger --action=add /dev/uinput" "$ sudo usermod" "nothing was changed"
CHECKS=$((CHECKS + 1))
[[ "$(grep -oE 'udevadm control|modprobe uinput|udevadm trigger' "$OUT" | tr '\n' ,)" == \
  "udevadm control,modprobe uinput,udevadm trigger," ]] || problem "the order of the uinput commands"

CASE="the module of uinput is loaded"
mkdir -p "$SYS/sys/class/misc/uinput"
setup --dry-run --optional
expect "$ sudo udevadm trigger"
refute "modprobe uinput" "uinput.conf'"

CASE="options for the camera are there, but nothing loads it"
system ID=debian
mkdir -p "$SYS/etc/modprobe.d" "$SYS/etc/modules-load.d"
echo "options v4l2loopback video_nr=3" >"$SYS/etc/modprobe.d/obs.conf"
setup --dry-run --optional
expect "| sudo tee /etc/modules-load.d/v4l2loopback.conf" \
  "sudo modprobe -r v4l2loopback; sudo rm -f /etc/modules-load.d/v4l2loopback.conf"
refute "| sudo tee /etc/modprobe.d" "rm -f /etc/modprobe.d"

CASE="the camera step was interrupted between its files"
rm "$SYS/etc/modprobe.d/obs.conf"
echo 'options v4l2loopback devices=1 video_nr=10 card_label="Rizzy Deck Camera" exclusive_caps=1' \
  >"$SYS/etc/modprobe.d/v4l2loopback.conf"
setup --dry-run --optional
expect "| sudo tee /etc/modules-load.d/v4l2loopback.conf" \
  "rm -f /etc/modprobe.d/v4l2loopback.conf /etc/modules-load.d/v4l2loopback.conf"
refute "| sudo tee /etc/modprobe.d"
CASE="removing names the camera's files"
setup --dry-run --uninstall
expect "rm -f /etc/modprobe.d/v4l2loopback.conf"
refute "/etc/modules-load.d/v4l2loopback.conf"

CASE="another file loads the camera already"
rm "$SYS/etc/modprobe.d/v4l2loopback.conf"
echo v4l2loopback >"$SYS/etc/modules-load.d/obs.conf"
setup --dry-run --optional
expect "| sudo tee /etc/modprobe.d/v4l2loopback.conf" "modules-load.d/obs.conf"
refute "| sudo tee /etc/modules-load.d/v4l2loopback.conf"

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

# ---------------------------------------------------------------- a ready program

READY="$WORK/ready one"
printf '#!%s\necho rizzy-deck 9\n' "$BASH_PATH" >"$READY"
chmod +x "$READY"
ready() { # case, texts
  CASE="a ready program on $1"
  installed no
  setup --dry-run --binary "$READY"
  expect_code 0
  expect "${@:2}" "Build      none: the ready program $READY" "$ packaging/linux/install.sh '$READY'" \
    "== ffmpeg" "nothing was changed"
  refute "$ cargo" "$ rustup" "rustup.rs" "-dev " "-devel" "libclang"
  expect_no_changes
}
system ID=arch
ready arch "sudo pacman -S --needed libpipewire alsa-lib"
system ID=debian VERSION_CODENAME=trixie
stand_in dpkg "exit 1"
ready "Debian 13" "$ sudo apt-get install libpipewire-0.3-0t64 libasound2t64 libxkbcommon0"
system ID=fedora
ready fedora "$ sudo dnf install pipewire-libs alsa-lib"
system ID=opensuse-tumbleweed
ready Tumbleweed "$ sudo zypper install libpipewire-0_3-0 libasound2"
CASE="a ready program on Debian 12"
system ID=debian VERSION_CODENAME=bookworm
stand_in dpkg-query "[[ \$2 == *Version* ]] && echo 2.36-9+deb12u14"
stand_in dpkg "[[ \$* == '--compare-versions 2.36-9+deb12u14 lt 2.38' ]]"
setup --dry-run --deps --binary "$READY"
expect "$ sudo apt-get install libpipewire-0.3-0 libasound2 libxkbcommon0" "No graphics driver"
refute t64
CASE="a ready program with its packages there"
installed yes
setup --dry-run --deps --binary "$READY"
expect "everything that the program needs to run is installed" "Nothing to install"
refute "  $ "
CASE="a ready program on a system it does not know"
system ID=void
setup --dry-run --binary "$READY"
expect_code 1
expect "The program needs" "scripts/setup.sh --install --binary '$READY'"
refute "The build needs"
CASE="a wrong path of a ready program"
setup --dry-run --binary "$WORK/none"
expect_code 2
expect "there is no file $WORK/none"
setup --dry-run --binary "$WORK"
expect_code 2
setup --dry-run --binary
expect_code 2
expect "needs the path"
CASE="a ready program that is not executable"
: >"$WORK/plain"
setup --dry-run --binary "$WORK/plain"
expect_code 2
expect "is not executable"
CASE="a ready program with what does not go with it"
for option in --build --debug --uninstall; do
  setup --dry-run "$option" --binary "$READY"
  expect_code 2
done

# ---------------------------------------------------------------- what real runs in containers showed

CASE="apt was killed before"
system ID=debian
installed no
mkdir -p "$SYS/var/lib/dpkg/updates"
: >"$SYS/var/lib/dpkg/updates/0003"
setup --dry-run --deps
expect "was cut off" "$ sudo dpkg --configure -a"
refute "--reinstall"
expect_no_changes
CASE="apt was killed while it unpacked a package"
rm "$SYS/var/lib/dpkg/updates/0003"
stand_in dpkg-query "[[ \$2 != *Eflag* ]] || printf 'ok bash\\nreinstreq dbus\\n'"
setup --dry-run --deps --yes
expect "$ sudo env DEBIAN_FRONTEND=noninteractive apt-get install -y --reinstall dbus"
CASE="--yes keeps the packages of apt from asking"
installed no
setup --dry-run --deps --yes
expect "$ sudo env DEBIAN_FRONTEND=noninteractive apt-get install -y build-essential"
refute "was cut off"

CASE="in a container"
: >"$SYS/run/.containerenv"
setup --dry-run --optional
expect_code 0
expect "This is a container" "/dev/uinput, for macros and pasting: not possible" \
  "kernel module: not possible in a container" "$ sudo usermod"
refute "modprobe" "udevadm" "sudo tee"
expect_no_changes

CASE="systemd of the user cannot be reached"
stand_in systemctl "echo no bus >&2; exit 1"
setup --dry-run --optional
expect "cannot be asked to start it" "== ffmpeg"
refute "$ systemctl" "no bus"
expect_no_changes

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
unknown "Leap Micro, which names Leap" ID=opensuse-leap-micro VERSION_ID=6.1 \
  'ID_LIKE="suse opensuse opensuse-leap suse-microos"'
unknown "MicroOS" ID=opensuse-microos 'ID_LIKE="suse opensuse opensuse-tumbleweed"' VERSION_ID=20261220
unknown "Leap 15.6, too old" ID=opensuse-leap 'ID_LIKE="suse opensuse"' VERSION_ID=15.6
unknown "SLES 15, too old" ID=sles 'ID_LIKE="suse"' VERSION_ID=15.7
unknown "Ubuntu 22.04, too old" ID=ubuntu ID_LIKE=debian UBUNTU_CODENAME=jammy
expect "Ubuntu 24.04 and Debian 13 work" "Debian 12 only runs a ready program"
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

macos() { # version, 1 for an Apple processor
  stand_in uname "[[ \$1 == -r ]] && echo 24 || echo Darwin"
  stand_in sw_vers "echo $1"
  stand_in sysctl "echo ${2:-0}"
}
BUNDLE="$ env TARGET=x86_64-apple-darwin scripts/bundle-macos.sh"
CASE="macOS with nothing"
system
installed no
macos 14.2
setup --dry-run
expect_code 0
expect "$ xcode-select --install" "$BUNDLE" "$ ditto " \
  "Applications/Rizzy Deck.app" "$ brew install ffmpeg" "$ brew install tesseract tesseract-lang" \
  "$ brew install --cask blackhole-2ch" "Privacy_ListenEvent" "Accessibility" \
  "clippy --target x86_64-apple-darwin"
refute "sudo" "/dev/uinput" "Privacy_Microphone" "Privacy_Camera"
expect_no_changes

CASE="an Intel rustup on an Apple processor"
macos 15.0 1
stand_in rustup "[[ \$1 == target ]] && echo x86_64-apple-darwin || echo $CHANNEL-x86_64-apple-darwin"
setup --dry-run --deps --build
expect "not its library for aarch64-apple-darwin" \
  "$ rustup target add --toolchain $CHANNEL aarch64-apple-darwin" \
  "$ env TARGET=aarch64-apple-darwin scripts/bundle-macos.sh"
refute "$ rustup toolchain install"
expect_no_changes
CASE="a rustup that fits the processor"
stand_in rustup "[[ \$1 == target ]] && echo aarch64-apple-darwin || echo $CHANNEL-aarch64-apple-darwin"
setup --dry-run --deps
expect "Rust $CHANNEL is there"
refute "$ rustup"

CASE="macOS without Homebrew"
rm "$BIN/brew" "$BIN/rustup"
macos 14.2
setup --dry-run --debug
expect "https://brew.sh" "$BUNDLE --debug" "nothing can be recorded without it (needs Homebrew)" \
  "OBS Studio, for the virtual camera (needs Homebrew)"
refute "$ brew"

CASE="macOS without Homebrew, with everything from elsewhere"
stand_in ffmpeg "[[ \$1 == -version ]] && echo 'ffmpeg version 8.1 Copyright' || echo libx264"
stand_in tesseract "exit 0"
mkdir -p "$SYS/Applications/OBS.app" "$SYS/Library/Audio/Plug-Ins/HAL/BlackHole2ch.driver"
setup --dry-run --optional
expect_code 0
refute "Homebrew, which" "(needs Homebrew)" "$ brew"

CASE="macOS with Homebrew, with everything from elsewhere"
stand_in brew "exit 1"
setup --dry-run --optional
expect "not from Homebrew"
refute "$ brew"
rm "$BIN/ffmpeg" "$BIN/tesseract"

CASE="Homebrew that is not in the PATH yet"
system
mkdir -p "$SYS/opt/homebrew/bin"
mv "$BIN/brew" "$SYS/opt/homebrew/bin/brew"
setup --dry-run --optional
expect "$ brew install ffmpeg" "$ brew install --cask obs"
refute "https://brew.sh"

CASE="removing on macOS"
mkdir -p "$SYS/Applications/Rizzy Deck.app/Contents/Library/SystemExtensions"
setup --dry-run --uninstall
expect_code 0
expect "tccutil reset All dev.rizzy.deck" "camera extension" "systemextensionsctl list"
CHECKS=$((CHECKS + 1))
[[ "$(grep -n tccutil "$OUT" | cut -d: -f1)" -lt "$(grep -nF '$ rm -rf' "$OUT" | cut -d: -f1)" ]] ||
  problem "the hint about permissions comes after the removal"
expect_no_changes
rm -r "$SYS/Applications/Rizzy Deck.app/Contents"
setup --dry-run --uninstall
refute "camera extension"

CASE="a ready app on macOS"
mkdir -p "$WORK/Rizzy Deck.app/Contents/MacOS"
setup --dry-run --binary "$WORK/Rizzy Deck.app"
expect_code 2
expect "is not the app"
cp "$READY" "$WORK/Rizzy Deck.app/Contents/MacOS/rizzy-deck"
setup --dry-run --binary "$WORK/Rizzy Deck.app/"
expect_code 0
expect "$ ditto '$WORK/Rizzy Deck.app' "
refute "xcode-select" "$ env TARGET" "rustup"
expect_no_changes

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
expect "$ cargo build --locked -p rizzy-deck" "target/debug/licenses" "target/debug/rizzy-deck"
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
yes_file="$WORK/yes"
printf 'y\n%.0s' 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 >"$yes_file"

CASE="the plan does not download Rust"
installed yes
stand_in rustup "echo 1.0.0-x86_64-unknown-linux-gnu"
setup --build
expect_code 0
expect "in cargo's target directory"
not_called "cargo metadata"
CASE="the plan asks the right cargo for its folder"
installed yes
stand_in cargo "echo '{\"target_directory\":\"/somewhere/else\"}'"
setup --build
expect "in /somewhere/else"
called "cargo metadata --format-version 1 --no-deps"

CASE="a failed cask does not stop the rest"
# This one adds the real /usr/local/bin to the end of the PATH; the stand-ins go first.
installed no
macos 15.0 1
stand_in brew "[[ \$1 != list && \$2 != --cask ]]"
ANSWERS="$yes_file"
setup --optional
ANSWERS=""
expect_code 0
expect "Homebrew could not install it" "Privacy_ListenEvent"
called "brew install --cask obs"
refute "brew uninstall --cask"
if grep -qsE '^ID(_LIKE)?=.*(arch|debian|fedora|suse)' /etc/os-release; then
  installed no
  CASE="--yes takes no for groups, rules and modules"
  setup --optional --yes
  expect_code 0
  CHECKS=$((CHECKS + 1))
  if grep -E "usermod|modprobe|udevadm|/etc/" "$LOG"; then problem "--yes changed the system"; fi

  CASE="PipeWire that does not start does not stop the rest"
  installed no
  stand_in systemctl "[[ \$2 == show-environment ]]"
  setup --optional --yes
  expect_code 0
  expect "systemd could not do it" "== ffmpeg"
  refute "disable --now"

  installed no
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
notices() { # folder, content: what scripts/make-notices.py writes beside a program
  mkdir -p "$1/licenses"
  echo "$2" >"$1/licenses/third-party.txt"
  echo Rust >"$1/licenses/rust-standard-library.html"
  echo songs >"$1/licenses/songs-notice.txt"
}
notices "$WORK/target/release" crates
PLACED="$WORK/prefix dir/share/licenses/rizzy-deck"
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
CHECKS=$((CHECKS + 1))
diff -r "$WORK/target/release/licenses" "$PLACED" || problem "the notices are not those beside the program"
expect "are not of the Cargo.lock here"
refute "do not pass it on"
LOCK="$(sha256sum <"$ROOT/Cargo.lock")"
CRATES="Cargo.lock: ${LOCK%% *}"
notices "$WORK/target/release" "$CRATES"
place --install --yes
expect_code 0
refute "are not of the Cargo.lock here"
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
expect "The build is still in $WORK/target"
CASE="removing twice"
place --uninstall --yes
expect_code 0
expect "nothing to remove"
CASE="a program without its notices"
place --install --yes
place --install --yes --binary "$READY"
expect_code 0
expect "do not pass it on"
CHECKS=$((CHECKS + 3))
[[ ! -e "$PLACED/third-party.txt" ]] || problem "it has the notices of another program"
cmp -s "$ROOT/crates/deck-songs/data/NOTICE.txt" "$PLACED/songs-notice.txt" || problem "no notice about songs"
[[ "$(find "$PLACED" -type f | wc -l)" == "$(grep -c '^[a-z]' "$ROOT/packaging/licenses/files.txt")" ]] ||
  problem "not the notices of files.txt"
place --uninstall --yes
CASE="removing takes along what belongs to it"
stand_in update-desktop-database ": >\"\$1/mimeinfo.cache\""
place --install --yes --binary "$READY"
expect_code 0
expect "It starts here: rizzy-deck 9" "Installed."
: >"$WORK/prefix dir/bin/rizzy-deck.new"
: >"$WORK/prefix dir/bin/other"
place --uninstall --yes
CHECKS=$((CHECKS + 2))
[[ "$(find "$WORK/prefix dir" -type f)" == "$WORK/prefix dir/bin/other" ]] || problem "files were left behind, or too many are gone"
[[ ! -e "$WORK/prefix dir/share/licenses" ]] || problem "the folder of the licenses was left behind"
rm "$BIN/update-desktop-database" "$WORK/prefix dir/bin/other"

CASE="a program that opened files without having been chosen is named"
stand_in xdg-mime "[ \"\$1\" = query ] || exit 9
[ \"\$3\" = image/png ] || exit 0
if [ -e '$WORK/prefix dir/share/applications/rizzy-deck.desktop' ] && [ ! -e '$WORK/chosen' ]; then
  echo rizzy-deck.desktop; else echo other.desktop; fi"
place --install --yes --binary "$READY"
expect_code 0
expect "xdg-mime default other.desktop image/png"
refute "image/jpeg"
place --uninstall --yes
: >"$WORK/chosen"
place --install --yes --binary "$READY"
expect "Installed."
refute "xdg-mime default"
place --uninstall --yes
rm "$WORK/chosen" "$BIN/xdg-mime"
stand_in xdg-mime "[ \"\$1\" = query ] || exit 9
[ \"\$3\" = image/png ] || exit 0
if [ -e '$WORK/taker/.local/share/applications/rizzy-deck.desktop' ]; then
  echo rizzy-deck.desktop; else echo other.desktop; fi"
entry_only() { # arguments of make-desktop-entry.sh
  env -i PATH="$BIN" HOME="$WORK/taker" "$BASH_PATH" "$ROOT/scripts/make-desktop-entry.sh" \
    --binary "$READY" "$@" >"$OUT" 2>&1 || problem "make-desktop-entry.sh failed"
}
entry_only
expect "xdg-mime default other.desktop image/png"
refute "image/jpeg"
# The second time nothing changes, and there is nothing to bring back.
entry_only
refute "xdg-mime default"
rm "$BIN/xdg-mime"

CASE="a path that needs escapes is one word in the launcher entries"
ODD="$WORK/a \"b\" \$c & 100%"
ESCAPED="$WORK/a \\\\\"b\\\\\" \\\\\$c & 100%%"
mkdir "$ODD"
cp "$READY" "$ODD/deck.AppImage"
env -i PATH="$BIN" HOME="$ODD" "$BASH_PATH" "$ROOT/packaging/linux/install.sh" "$READY" >"$OUT" 2>&1 ||
  problem "install.sh failed"
env -i PATH="$BIN" HOME="$WORK/entries" "$BASH_PATH" "$ROOT/scripts/make-desktop-entry.sh" \
  --binary "$ODD/deck.AppImage" >"$OUT" 2>&1 || problem "make-desktop-entry.sh failed"
CHECKS=$((CHECKS + 7))
grep -qxF "Exec=nice -n 0 \"$ESCAPED/.local/bin/rizzy-deck\" quit" "$ODD/.local/share/applications/rizzy-deck.desktop" ||
  problem "the entry of install.sh"
grep -qxF "Exec=nice -n 0 \"$ESCAPED/deck.AppImage\" quit" "$WORK/entries/.local/share/applications/rizzy-deck.desktop" ||
  problem "the entry of make-desktop-entry.sh"
grep -qxF "Exec=nice -n 0 \"$ESCAPED/.local/bin/rizzy-deck\" %F" "$ODD/.local/share/applications/rizzy-deck.desktop" ||
  problem "the entry of install.sh takes no files"
grep -qxF "Exec=nice -n 0 \"$ESCAPED/deck.AppImage\" %F" "$WORK/entries/.local/share/applications/rizzy-deck.desktop" ||
  problem "the entry of make-desktop-entry.sh takes no files"
[[ -z "$(find "$ODD" "$WORK/entries" -name '*mimeapps.list')" ]] || problem "a default program was changed"

CASE="installing from the unpacked archive"
ARCHIVE="$WORK/rizzy-deck-9-linux-x86_64"
CHECKS=$((CHECKS + 1))
if "$ROOT/scripts/build-tarball.sh" "$READY" "$ARCHIVE.tar.gz" >"$OUT" 2>&1; then problem "packed without notices"; fi
expect "there are no notices in"
notices "$(dirname "$READY")" "Cargo.lock: of older crates"
CHECKS=$((CHECKS + 1))
if "$ROOT/scripts/build-tarball.sh" "$READY" "$ARCHIVE.tar.gz" >"$OUT" 2>&1; then problem "packed with old notices"; fi
expect "are not of this Cargo.lock"
notices "$(dirname "$READY")" "$CRATES"
"$ROOT/scripts/build-tarball.sh" "$READY" "$ARCHIVE.tar.gz" >"$OUT" 2>&1 || problem "build-tarball.sh failed"
tar --extract --file "$ARCHIVE.tar.gz" --directory "$WORK"
archive() { # arguments of install.sh
  env -i PATH="$BIN" HOME="$WORK/unpacked" "$BASH_PATH" "$ARCHIVE/install.sh" "$@" >"$OUT" 2>&1 ||
    problem "install.sh $* failed: $(tail -n 3 "$OUT")"
}
archive
expect "Installed."
CHECKS=$((CHECKS + 5))
[[ "$("$WORK/unpacked/.local/bin/rizzy-deck")" == "rizzy-deck 9" ]] || problem "the program is not there"
[[ "$(find "$WORK/unpacked" -type f | wc -l)" == 6 ]] || problem "not six files"
CHECKS=$((CHECKS + 1))
[[ "$(cat "$WORK/unpacked/.local/share/licenses/rizzy-deck/third-party.txt")" == "$CRATES" ]] || problem "no notices"
archive
expect "nothing was changed"
archive --uninstall
[[ -z "$(find "$WORK/unpacked" -type f)" ]] || problem "files were left behind"

CASE="a ready program that does not start here"
printf '#!%s\necho "libm.so.6: version GLIBC_2.99 not found" >&2\nexit 1\n' "$BASH_PATH" >"$WORK/newer"
chmod +x "$WORK/newer"
place --install --yes --binary "$WORK/newer"
expect_code 1
expect "does not start on this system" "built on a newer system" "it was not installed"
CHECKS=$((CHECKS + 1))
[[ -z "$(find "$WORK/prefix dir" -type f)" ]] || problem "it was installed"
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
