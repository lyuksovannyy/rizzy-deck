# rizzy-deck

A desktop deck for Windows, macOS and Linux: a universal command palette (math, settings search, web search,
AI), global shortcuts, a macro builder, a clipboard history, a soundboard, an audio mixer with effects and
voice changing, and a scene recorder with per-source recording, a virtual camera and Discord sources through
a Sunbird plugin.

## Stack

- **GPUI Kit** (`gpui-kit` 1.1, built on its `gpui-fast` backend) draws every built-in screen.
- **Native Shell** (`nsh-platform-gpui` 0.11) is the extension surface: sandboxed nsh views embedded in the
  Kit window. Both frameworks share one GPUI (GPUI Fast). Never add the upstream `gpui` crate or enable
  gpui-kit's default features: that links a second GPUI.
- Rust 1.101 (`rust-toolchain.toml`), edition 2024, resolver 3.

## Layout

`packaging/` has the icon, the Linux launcher entry with its install script, and the macOS bundle. `README.md`
has the status of each feature per OS: update it when something is run on an OS for the first time.

`crates/*` are the workspace members. Only `deck-app` (the `rizzy-deck` binary) and `deck-ext` depend on
GPUI. Every other crate is UI-free, so it builds and tests in seconds.

| Crate | Owns |
|---|---|
| `deck-core` | Paths, settings store, shortcut and key types, accent colors, fuzzy matching, commands, media frame types |
| `deck-process` | Child processes that are stopped together with everything they start |
| `deck-macos` | What several crates need from macOS: permissions, Core Audio process taps, versions |
| `deck-math` | Calculator: expressions, functions, number bases, unit conversion |
| `deck-emoji` | Emojis and Unicode symbols from generated tables (`data/generate.py`), their search, text styles, what was used |
| `deck-palette` | Palette engine: providers, ranking, web search engines, browsers, app launcher entries |
| `deck-ai` | AI: HTTP APIs and local CLI harnesses (claude, codex, omp, pi, custom), streaming |
| `deck-hotkeys` | Global shortcuts: XDG portal, evdev, X11, Windows, macOS |
| `deck-input` | Input simulation and focused-window detection |
| `deck-macros` | Macro model and engine (pushie-compatible) |
| `deck-clipboard` | Clipboard history: watching and setting the clipboard per OS, tabs and pins, search, limits, the store on disk. It never logs content |
| `deck-radial` | Radial menus: model, geometry, sessions, pointer capture per OS |
| `deck-dsp` | Effects, voice changers, meters, spectrum (pure DSP, no I/O) |
| `deck-audio` | Devices, streams, resampling, the mixer graph (channels; monitor, stream and microphone mixes), meters |
| `deck-routing` | Virtual audio devices, per-app stream routing, microphone rules per OS |
| `deck-soundboard` | Sound library, decoding, playback voices |
| `deck-capture` | Screen, window, camera and audio capture per OS |
| `deck-recorder` | Scenes, compositor, encoders, per-source recording, instant replay |
| `deck-vcam` | Virtual camera output |
| `deck-sunbird` | Protocol and receiver for Discord sources; the Sunbird plugin is in `sunbird-plugin/` |
| `deck-sunbird-native` | The plugin's native library, loaded into Discord: taps the decoded media and serves `deck-sunbird`. It must never panic, block or write outside its own folders there; see its crate documentation. Release builds of `deck-app` build and include it (`crates/deck-app/build.rs`; `RIZZY_DECK_BUNDLE_PLUGIN=0` turns that off, `=1` turns it on for debug builds), and `sunbird-plugin/scripts/install.sh` builds and installs it alone |
| `deck-ext` | Native Shell extension host |
| `deck-app` | The GPUI Kit application |

## Rules for every crate

- **No async runtime.** No tokio. Blocking APIs, `std::thread` workers and `flume` channels for events.
  GPUI has its own executor; the app bridges channels into it. `zbus` is used through `zbus::blocking`.
- **Platform code** sits behind a small backend trait, one module per OS under `cfg`, plus a fallback that
  returns a typed `Unsupported` error. All three OSes must compile; nothing may `compile_error!` or panic
  because of the platform. Code for an OS that could not be run here is still written in full, and the
  module doc says "not run on this OS yet".
- **A feature that needs something the OS does not provide** (a driver, a permission, a kernel module, an
  external program) detects it at run time and returns an error that says what is missing and how to get it.
  Never fake success.
- Errors: `thiserror` enums per crate. Logging: the `log` crate. No `unwrap`/`expect` outside tests, except
  for invariants explained in a comment.
- Config and data are `serde` types. Persisted files are TOML (settings) or JSON (libraries, scenes), written
  atomically (temp file, then rename).
- `unsafe` only in FFI modules, each block with a `// SAFETY:` comment.
- Every crate has unit tests for its logic; anything that needs a device, a display or the network is behind
  an `#[ignore]` test or an example binary, never in the default test run.
- Dependencies go in the crate's own `Cargo.toml`. Do not edit the root `Cargo.toml` or commit `Cargo.lock`
  from a feature branch; the lock file is regenerated on `main` after merges.
- Two versions of `zbus` are linked, and that is accepted: `accesskit_unix`, `atspi` and `nsh-platform-gpui`
  need 5, and `ashpd`, `notify-rust`, `oo7` and `ksni` need 6. The workspace's own crates that use it directly
  stay on 5. Neither can go before those crates move.
- A damaged data file is never overwritten: use `deck_core::fs::load_json_or_set_aside` (or `set_aside`) and
  report it with `Diagnostic::set_aside`, or leave the file in place and return an error.
- Real-time audio callbacks never allocate, lock a mutex that a non-real-time thread holds for long, or log.

## Design

Raycast is the reference: a dark, dense, keyboard-first UI with a translucent blurred window, 8 to 12 px
radii, a 13 px base font, quiet separators, and one accent color. The default accent is green; the user picks
another (or a custom color) in Settings, and it applies live. Take every color from the theme and the accent,
never a literal in a view.

## Working in this repo

- **Never touch the user's input on this machine.** Do not run code that creates a uinput or other virtual
  input device, grabs a `/dev/input` device, sends synthetic keys, clicks, motion or wheel events, or installs
  an input hook: the desktop treats a virtual mouse as a real one, and a test once clicked all over the user's
  screen. Tests and examples of that kind are written, marked `#[ignore = "creates input devices: run only
  when asked by the user"]`, and not run. Test the logic through a fake device layer instead. When running the
  real app, set `RIZZY_DECK_NO_INPUT_DEVICES=1`.
- Feature work happens in its own git worktree on a `feat/<name>` branch, is committed in small commits and
  pushed to `origin`. `main` only receives merges.
- Check before you commit: `cargo fmt`, `cargo clippy -p <crate> --all-targets -- -D warnings`,
  `cargo test -p <crate>`, `cargo check -p <crate> --target x86_64-pc-windows-gnu`, and
  `scripts/check-macos.sh clippy -p <crate>`. The script type-checks for macOS without Apple's SDK, with
  stand-ins for the C compiler and a target directory of its own; run it for the whole workspace
  (`scripts/check-macos.sh`) before a merge.
- The workflows in `.github/workflows` run only when started by hand (`workflow_dispatch`): whether to use CI
  is not decided, so do not add other triggers.
- macOS 14.2 is the oldest version. `docs/macos.md` has the packaging, the permissions, and what is still
  to be tried on a Mac. Keep it up to date when a feature changes there.
- Reference code on this machine (read-only): the Sunbird call recorder at
  `~/.t3/scratch/2026-12-22-can-you-make-sunbird-discord-35c0f079`, and clones of pushie and beamie at
  `~/.cache/rizzy-deck/ref/`. `~/.cache/rizzy-deck/ref/core-api.md` summarizes `deck-core`'s public API.

## Building on this machine

Never link a macOS build from a target directory that was used with stand-ins for the C compiler; the
shared one was, so run `cargo clean --target aarch64-apple-darwin` before a real one there.

The repo is on a slow USB disk and memory is tight. Always build with the shared target directory on the
NVMe drive, and a job cap, in every shell that runs cargo (worktrees included):

```sh
export CARGO_TARGET_DIR="$HOME/.cache/rizzy-deck/target" CARGO_BUILD_JOBS=8
```

Cargo serializes builds that share a target directory, so a command may wait on "Blocking waiting for file
lock"; that is expected, let it wait. Build one crate at a time (`-p <crate>`); do not build the whole
workspace from a feature branch. Never create a `target/` inside the repo or a worktree.

The shared directory is for checks of single crates. Builds from other worktrees can replace files in it while
yours runs; doctests in particular have failed with "can't find crate" or "extern location ... does not exist"
and passed when repeated alone. A full `cargo test --workspace` that has to give a trustworthy answer, such as
on `main` after merges, gets a directory of its own, which is large and is deleted after:

```sh
CARGO_TARGET_DIR="$HOME/.cache/rizzy-deck/target-full" cargo test --workspace
```

`libclang` is not installed system-wide. Crates that run bindgen (PipeWire for `deck-capture` and `deck-vcam`,
QuickJS for `deck-ext/tsx`) need these two variables as well, pointing at an unpacked copy of Arch's clang:

```sh
export LIBCLANG_PATH=/mnt/windows/rizzy-deck-build/clang/usr/lib
export BINDGEN_EXTRA_CLANG_ARGS="-I/mnt/windows/rizzy-deck-build/clang/usr/lib/clang/23/include"
```

`sudo pacman -S clang` makes them unnecessary.
