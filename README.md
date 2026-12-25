# rizzy-deck

A desktop deck for Linux, Windows and macOS. One program with a command palette, global shortcuts, macros,
radial menus, a soundpad, an audio mixer with effects, and a scene recorder with a virtual camera.

It is developed and run on Linux. **The Windows and macOS code is written and compiles, but nobody has run
it on those systems yet.** [Status](#status) has the details.

![The recorder page with a scene, its sources and the preview](docs/screenshots/recorder-studio.png)

## Features

- **Palette**: a window over any app that runs commands, starts applications, calculates (functions, number
  bases, units, dates), finds settings, searches the web and asks a language model.
- **Global shortcuts** for every command, sound, voice and macro, including mouse buttons.
- **Macros**: keys, text, mouse, delays, loops, conditions on the focused window, programs, microphone rules
  and any command of the deck. They can be recorded, and macros of
  [pushie](https://github.com/lyuksovannyy/pushie) can be imported.
- **Radial menus**: a shortcut opens a ring of up to nine actions around the pointer, over any app. The wheel
  turns to more pages. While a menu is open, the app underneath does not get the mouse.
- **Soundpad**: boards of sounds, played to your headphones, your microphone or both. Reads MP3, WAV, AIFF,
  FLAC, Ogg Vorbis, Opus, ALAC and AAC-LC.
- **Mixer**: channels from devices, applications, the soundpad and Discord, with separate volumes for what
  you hear and what others hear. Effects include equalizers, dynamics, noise removal (RNNoise), reverb,
  delay and voice changers.
- **Recorder**: scenes of displays, windows, cameras, images and Discord streams. It records the scene, each
  source in a file of its own, or both, and can keep the last seconds as an instant replay.
- **Virtual camera**: other programs see the scene as a webcam.
- **AI**: the Anthropic API, any OpenAI-compatible server (OpenAI, OpenRouter, Ollama, LM Studio and others),
  and command line tools such as `claude` and `codex`.
- **Extensions** in TypeScript, which run in a sandbox. See [Extensions](#extensions).

[docs/ROADMAP.md](docs/ROADMAP.md) lists what is planned.

## Status

- **Works**: run on Linux with the real system service or device, mostly through the tests and examples of
  each part. Long everyday use is still missing.
- **Partly**: runs on Linux, but not everything was tried; the notes say what.
- **Not run**: the code is there and compiles for this system. It has never been run there, so expect faults.
- **No**: this system does not offer it, or it is not written.

| Feature | Linux | Windows | macOS |
|---|---|---|---|
| Palette, calculator, application search | Works | Not run | Not run |
| Keyboard shortcuts | Works on KDE (Wayland) [1] | Not run | Not run |
| Mouse buttons as shortcuts | Works, needs the `input` group | Not run | Not run, needs Input Monitoring |
| Macros: simulated input | Works, needs access to `/dev/uinput` | Not run | Not run, needs Accessibility |
| Macros: conditions on the focused window | Works on KDE and Hyprland [2] | Not run | Not run, needs Accessibility |
| Radial menus | Partly: tested over a pretended mouse; keeping a real mouse from a game was not verified [3] | Not run | Not run, needs Accessibility |
| Mixer and soundpad | Works on PipeWire | Not run | Not run |
| Virtual audio devices, virtual microphone | Works on PipeWire | Not run, needs a driver such as VB-CABLE | Not run, needs a driver such as BlackHole |
| Moving an application to a mixer channel | Works on PipeWire | Not run | No |
| Capturing displays and windows | Works on KDE (Wayland); X11 only under Xwayland | Not run, Windows 10 1903 or later | Not run, macOS 12.3 or later |
| Capturing cameras | Partly: only a loopback device was tried | Not run | Not run |
| Recording, separate files, instant replay | Works, needs ffmpeg | Not run, needs ffmpeg | Not run, needs ffmpeg |
| Hardware encoders | NVENC works; others were not used for a recording | Not run | Not run |
| Virtual camera | Partly: read back with ffmpeg and GStreamer, not tried in Discord or a browser | Not run, needs an extra step, see below | Not run, needs OBS Studio 30 or later |
| Discord: who is in the call and who speaks | Partly: tested without a live call | Not run; without who speaks | Not run; without who speaks |
| Discord: voices, streams and cameras | Partly: 64-bit PCs only, tested without a live call | No | No |
| AI: command line tools and Ollama | `claude`, `codex`, `omp`, `opencode` and Ollama work; `pi` and `gemini` were not run | Not run | Not run |
| AI: Anthropic, OpenAI and OpenRouter servers | Partly: tested against a local stand-in, no real answer yet | Not run | Not run |
| Extensions | Works | Not run | Not run |

1. Through the desktop's shortcut portal, which asks once per shortcut. X11 was tried under Xwayland. GNOME
   and Hyprland were not tried.
2. GNOME needs an extension. GNOME, Sway and i3 were not tried.
3. Taking the mouse needs the `input` group; without it the menu's window takes the clicks, but a game that has
   locked the pointer still sees its motion. The menu opens at the pointer on KDE, Hyprland and X11, and in the
   middle of the screen on other Wayland desktops.

The **Diagnostics** page of the app shows what works on the computer it runs on, what is missing, and the
command that adds it.

## What it needs at run time

Everything here is optional except where it says so. A feature whose requirement is missing says so and the
rest keeps working.

### Linux

| For | Needed |
|---|---|
| Starting at all | the libraries of PipeWire, ALSA, xkbcommon (with its X11 part) and xcb, and a graphics driver with Vulkan or OpenGL |
| Virtual devices, moving applications | a running PipeWire with WirePlumber |
| Capturing displays and windows on Wayland | an XDG desktop portal with screen casting |
| Recording | `ffmpeg` 5.1 or later in the `PATH` |
| Virtual camera | the kernel module `v4l2loopback`, loaded with `exclusive_caps=1`. Without it, a PipeWire camera is used, which fewer programs see |
| Simulated keys and mouse | write access to `/dev/uinput` |
| Mouse buttons as shortcuts, recording macros, keeping the mouse from games in radial menus | the group `input` |

Access to `/dev/uinput` for whoever sits at the computer:

```sh
echo 'KERNEL=="uinput", SUBSYSTEM=="misc", OPTIONS+="static_node=uinput", TAG+="uaccess"' |
  sudo tee /etc/udev/rules.d/60-rizzy-deck-uinput.rules
sudo udevadm control --reload
sudo udevadm trigger --action=add /dev/uinput
```

The group `input`, after which you log out and in again. Every program you run can then read your
keyboard:

```sh
sudo usermod -aG input $USER
```

### Windows

| For | Needed |
|---|---|
| Recording | `ffmpeg` 5.1 or later in the `PATH` or beside the program: `winget install Gyan.FFmpeg` |
| Virtual microphone and channels | a virtual audio driver such as VB-CABLE or VoiceMeeter |
| Virtual camera | Windows 11 and the registered camera DLL (see [Build on Windows](#build-on-windows)), or an installed OBS Studio |

Windows of programs that run as administrator ignore simulated input, unless rizzy-deck runs as administrator
too.

### macOS

| For | Needed |
|---|---|
| Recording | `ffmpeg` 5.1 or later: `brew install ffmpeg` |
| Virtual microphone and channels | a virtual audio driver such as BlackHole |
| Virtual camera | OBS Studio 30 or later, on macOS 13 or later |

macOS asks for these permissions: Screen Recording to capture displays and windows, Camera, Microphone,
Accessibility for macros and radial menus, and Input Monitoring for mouse buttons as shortcuts.

## Build

You need Rust through [rustup](https://rustup.rs). `rust-toolchain.toml` picks the version (1.101).

A release build compiles several hundred crates and takes several minutes. The program is about 140 MB.

### Build on Linux

You need a C compiler, `pkg-config`, libclang, and the development files of PipeWire, ALSA, xkbcommon with its
X11 part, and xcb.

```sh
# Arch
sudo pacman -S --needed base-devel clang pipewire alsa-lib libxkbcommon libxkbcommon-x11 libxcb
```

```sh
# Debian, Ubuntu (package names not tried)
sudo apt install build-essential pkg-config libclang-dev libpipewire-0.3-dev libasound2-dev \
  libxkbcommon-dev libxkbcommon-x11-dev libxcb1-dev
```

```sh
cargo run --release -p rizzy-deck
```

libclang generates the bindings of PipeWire and of QuickJS, which runs extensions in TypeScript. If it is not
in a standard place, set `LIBCLANG_PATH` to the folder that has `libclang.so`.

To install the program for your user, with an entry in the application menu and an icon:

```sh
cargo build --release -p rizzy-deck
packaging/linux/install.sh
```

It installs into `~/.local`; `PREFIX` changes that, and `--uninstall` removes it again. For a package, set
`DESTDIR` too.

### Build on Windows

Not tried on Windows; the code was only type-checked from Linux. The expected steps:

1. Install the Visual Studio Build Tools with the C++ workload, and LLVM for libclang
   (`winget install LLVM.LLVM`). Set `LIBCLANG_PATH` to `C:\Program Files\LLVM\bin`.
2. `cargo build --release -p rizzy-deck`
3. Copy `target\release\rizzy-deck.exe` to a folder below `C:\Program Files`.

For the camera of Windows 11, also build its DLL, copy it next to the program, and register it once as
administrator. Windows loads it into a service that cannot read your user folders:

```bat
cargo build --release -p deck-vcam --example rizzy_deck_camera_source
copy target\release\examples\rizzy_deck_camera_source.dll "C:\Program Files\rizzy-deck\"
regsvr32 "C:\Program Files\rizzy-deck\rizzy_deck_camera_source.dll"
```

There is no installer yet.

### Build on macOS

Not tried on macOS. The expected steps:

```sh
xcode-select --install
cargo build --release -p rizzy-deck
packaging/macos/bundle.sh
```

The script makes `rizzy-deck.app` next to the built program. Use the bundle and not the bare program: macOS
ends a program that opens a camera without the text in the bundle's `Info.plist`. The script signs for this
Mac only, unless `SIGN_IDENTITY` names a certificate; it does not notarize.

### Build without libclang

`cargo build --release -p rizzy-deck --no-default-features` leaves out extensions in TypeScript. On Windows
and macOS that removes the need for libclang. On Linux, PipeWire still needs it.

## Use

The first start shows a short welcome. After that the program stays in the tray. The palette opens with
Ctrl+Alt+Space on Linux, Alt+Space on Windows and Option+Space on macOS; the shortcut can be changed under
Shortcuts.

A second start talks to the running one:

```sh
rizzy-deck toggle-palette
rizzy-deck settings appearance.accent
rizzy-deck --help
```

| | Linux | Windows | macOS |
|---|---|---|---|
| Settings | `~/.config/rizzy-deck` | `%APPDATA%\rizzy-deck` | `~/Library/Application Support/rizzy-deck` |
| Macros, radial menus, sounds, scenes | `~/.local/share/rizzy-deck` | `%LOCALAPPDATA%\rizzy-deck\data` | `~/Library/Application Support/rizzy-deck/data` |
| Log | `~/.local/state/rizzy-deck` | `%LOCALAPPDATA%\rizzy-deck\state` | `~/Library/Application Support/rizzy-deck/state` |

`RIZZY_DECK_HOME` puts all of them below another folder, as a separate instance. With
`RIZZY_DECK_NO_INPUT_DEVICES=1` the program creates no virtual keyboard or mouse, reads no input device and
installs no input hook.

## Discord

Discord calls come from a plugin for [Sunbird](https://github.com/sunbird-tools/sunbird), which runs in Discord
Phoenix. It passes on who is in the call and, on 64-bit Linux PCs, every voice, stream and camera.
[sunbird-plugin/README.md](sunbird-plugin/README.md) describes how to install it, what it does inside Discord
and its limits.

## Extensions

An extension is a folder with a `manifest.json` and a component in TSX or JavaScript. It can add commands, rows
in the palette, pages and panels. It runs in a sandbox and reaches only what its manifest declares and you
approve. Install one from its folder on the Extensions page.

[extensions/examples/color-tools-tsx](extensions/examples/color-tools-tsx) is a complete example, and
[extensions/types/deck-ui.d.ts](extensions/types/deck-ui.d.ts) has the types of the components.

## Development

The workspace is described in [CLAUDE.md](CLAUDE.md): what each crate does, and the rules for code. Each
crate's own documentation (`cargo doc -p <crate> --open`) has its design and what was tested on which system.

```sh
cargo test -p <crate>
cargo clippy -p <crate> --all-targets -- -D warnings
```

Tests that need a device, a display or the network are marked `#[ignore]`. **Some of them create a virtual
keyboard and mouse and use them**, which types and clicks in whatever has the focus. Read the reason in the
`#[ignore]` before you run one.
