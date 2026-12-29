# rizzy-deck

A desktop deck for Windows, macOS and Linux: a universal command palette (math, settings search, web search,
AI), global shortcuts, a macro builder, a clipboard history, an emoji picker, a soundboard, an audio mixer
with effects, voice changing and routes to several devices, and a scene recorder with per-source recording
and a virtual camera. Discord sources through a Sunbird plugin are for later: they are off and hidden unless
`[experimental] discord = true` is in the settings.

## Stack

- **GPUI Kit** (`gpui-kit` 1.1, built on its `gpui-fast` backend) draws every built-in screen.
- **Native Shell** (`nsh-platform-gpui` 0.11) is the extension surface: sandboxed nsh views embedded in the
  Kit window. Both frameworks share one GPUI (GPUI Fast). Never add the upstream `gpui` crate or enable
  gpui-kit's default features: that links a second GPUI.
- Rust 1.101 (`rust-toolchain.toml`), edition 2024, resolver 3.

## Layout

`packaging/` has the icon, the Linux launcher entry with its install script, and the macOS bundle. `README.md`
has the status of each feature per OS: update it when something is run on an OS for the first time.

`scripts/setup.sh` (Linux, macOS) and `scripts/setup.ps1` (Windows) install what the build needs, build, install
through the scripts in `packaging/` and `scripts/bundle-macos.sh`, and offer the optional steps. When a crate
needs a new system library or program, add its package there and in the README.

`scripts/make-notices.py` writes the notices of others for a package and fails at a license that is not allowed:
run it with `--check` after a change of the dependencies. A new file in `crates/*/data` with a license gets a line in
`packaging/licenses/files.txt`; `scripts/test-notices.py` checks that.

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
| `deck-hotkeys` | Global shortcuts: XDG portal, X11, Windows, macOS |
| `deck-input` | Input simulation and focused-window detection |
| `deck-layout` | Which layout a text was typed in: tables, conversion, language data |
| `deck-typing` | Reads what is typed for the layout fix: observes only, opt-in, a short buffer in protected memory. No key leaves it, in the API or in a log. Never a shortcut back end; only `deck-app` may use it |
| `deck-macros` | Macro model and engine (pushie-compatible) |
| `deck-clipboard` | Clipboard history: watching and setting the clipboard per OS, pins, hidden passwords and sensitive text, search, limits, the store on disk. It never logs content |
| `deck-radial` | Radial menus: model, geometry, sessions, pointer capture per OS |
| `deck-dsp` | Effects, voice changers, meters, spectrum (pure DSP, no I/O) |
| `deck-audio` | Devices, streams, resampling, the mixer graph (channels; monitor, stream and microphone mixes), meters |
| `deck-routing` | Virtual audio devices, per-app stream routing, microphone rules per OS |
| `deck-soundboard` | Sound library, decoding, playback voices |
| `deck-songs` | Song recognition: the signature of a sound (`data/NOTICE.txt` says what it was written from: keep to that, and never look at SongRec's code), the request to Shazam with its limits (no test, script or agent ever sends one: use `deck_songs::fake`), songs, music providers and the addresses they make, the history of recognized songs |
| `deck-capture` | Screen, window, camera and audio capture per OS, and single pictures of the screen |
| `deck-recorder` | Scenes, compositor, encoders, per-source recording, instant replay, playing and editing recordings, playing and editing single files of any origin (`takes/single.rs`; `takes/gif.rs` writes GIFs without ffmpeg), and pictures that need ffmpeg (`takes`) |
| `deck-vcam` | Virtual camera output |
| `deck-media` | Files that the viewer shows: what they are (the one list of extensions and MIME types), the files beside them, pictures with limits and upright, SVG drawings (never through the drawer of GPUI, which opens every file that a drawing names), smaller copies in pieces, animations, the files that were opened last. Edited files: the trash per OS, versions, replacing a file so that the old or the new one is always whole, documents about unsaved changes in the data folder (`media/edits`), and the changed pixels with their EXIF: `edit/cover.rs` replaces the pixels below a cover before anything else is made of them, and a test compares the bytes. It uses `deck-recorder` for letters, never the other way. No path is logged |
| `deck-vision` | Reading pictures on this machine: QR codes and barcodes and what is in them, text through what Windows and macOS have for it and through the Tesseract program (`ocr::Readers` shares the languages out and merges the lines), its languages, how to install them and the download of their data (`data/tessdata.json` from `data/generate.py`; tests use a local server only). What was read is never logged |
| `deck-sunbird` | Protocol and receiver for Discord sources; the Sunbird plugin is in `sunbird-plugin/` |
| `deck-sunbird-native` | The plugin's native library, loaded into Discord: taps the decoded media and serves `deck-sunbird`. It must never panic, block or write outside its own folders there; see its crate documentation. `deck-app` builds and includes it only with `RIZZY_DECK_BUNDLE_PLUGIN=1` (`crates/deck-app/build.rs`), and `sunbird-plugin/scripts/install.sh` builds and installs it alone |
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

Rules for every view:

- **An entry with actions of its own has a context menu.** Every row, card, tile or strip that can be deleted,
  edited, renamed, duplicated, moved or anything else opens those actions on a right click, at the pointer.
  The menu takes its items from the same source as the entry's button and its keys, so they cannot differ; it
  selects the entry it was opened on, works from the keyboard once open (and opens with Shift+F10 or the Menu
  key), and closes on Escape, on a click outside and after an action. A new list is not finished without it.
- Keys inside a window are listed in `crates/deck-app/src/builtin_keys.rs`, so that they give way to the user's
  shortcuts, and tooltips go through `steady_tooltip` in `crates/deck-app/src/ui/tooltip.rs`.

## Working in this repo

- **Never touch the user's input on this machine.** Do not run code that creates a uinput or other virtual
  input device, grabs a `/dev/input` device, sends synthetic keys, clicks, motion or wheel events, or installs
  an input hook: the desktop treats a virtual mouse as a real one, and a test once clicked all over the user's
  screen. Tests and examples of that kind are written, marked `#[ignore = "creates input devices: run only
  when asked by the user"]`, and not run. Test the logic through a fake device layer instead. When running the
  real app, set `RIZZY_DECK_NO_INPUT_DEVICES=1`. Nor read it: never run code that opens `/dev/input`,
  installs a keyboard hook or tap, or sets `RIZZY_DECK_READ_MY_KEYS`.
- **Nor the clipboard, the sound or the shortcuts.** Do not read or change the user's clipboard, change the
  default devices, nodes or links of the audio session, or register global shortcuts in the user's session.
  Run the real app only in a nested or headless compositor with its own D-Bus session and PipeWire and a
  temporary `RIZZY_DECK_HOME`.
- **Never run `scripts/setup.sh` on this machine without `--dry-run`**: it installs packages and can change
  groups, udev rules and kernel modules. After a change to it, run `scripts/test-setup.sh`, which uses stand-ins
  for every command; for a real run use a container. It has to work with bash 3.2
  (macOS), and `setup.ps1` with Windows PowerShell 5.1.
- Feature work happens in its own git worktree on a `feat/<name>` branch, is committed in small commits and
  pushed to `origin`. `main` only receives merges.
- Check before you commit: `cargo fmt`, `cargo clippy -p <crate> --all-targets -- -D warnings`,
  `cargo test -p <crate>`, `cargo check -p <crate> --target x86_64-pc-windows-gnu`, and
  `scripts/check-macos.sh clippy -p <crate>`. The script type-checks for macOS without Apple's SDK, with
  stand-ins for the C compiler and a target directory of its own; run it for the whole workspace
  (`scripts/check-macos.sh`) before a merge.
- `.github/workflows/build.yml` first calls `tests.yml` and then builds the files for users (Linux archive and AppImage,
  macOS, Windows). It runs when started by hand, where the form can leave the tests out, and for pushed version tags
  `v*`, for which the tests always run and which also make a draft release: a person publishes it. `tests.yml` has the
  format, the scripts' own checks, and clippy and all tests on Linux, macOS and Windows; it also starts by hand. Do not
  add triggers for ordinary pushes or pull requests. A test that fails on one OS for a reason that takes longer gets
  `#[cfg_attr(<OS>, ignore = "fails on <OS>: <reason>")]` and stays on for the others.
- The files that the viewer shows are listed in `crates/deck-media/src/kind.rs`, and again in the launcher entry,
  `scripts/make-desktop-entry.sh`, `Info.plist`, `packaging/windows/associations.iss` and `scripts/setup.ps1`. A test
  (`crates/deck-app/src/system/associations/packaging.rs`) compares them. No package or script makes the program the
  default for a file; only the button in its settings does.
- macOS 14.2 is the oldest version. `docs/macos.md` has the packaging, the permissions, and what is still
  to be tried on a Mac. Keep it up to date when a feature changes there.
- **Nothing of one machine goes into the repository**: no home folder, user or host name, mount point or
  private build folder in code, scripts, tests, documents or screenshots. Paths are found at run time or come
  from an option or the environment; examples use made-up ones such as `/home/you`. Run
  `scripts/check-paths.sh` before a commit. Where the worktrees, the build output and the reference code are
  on a particular computer is written in notes outside the repository (`CLAUDE.local.md`, or a `CLAUDE.md` in
  the folder above the worktrees).

## Building

- `libclang` is needed by bindgen for PipeWire and QuickJS; where it is not installed system-wide, set
  `LIBCLANG_PATH` (see the README and `scripts/setup.sh`).
- Every checkout and worktree has a build directory of its own. Never share one between checkouts, and run one
  cargo command at a time in each.
- `scripts/check-macos.sh` uses stand-ins for the C compiler and has a build directory of its own. Never link a
  real macOS build from it.
- `main` is merged into only at the last stage. Several branches are first put together on a copy of `main` in
  a worktree of its own, and checked there.
