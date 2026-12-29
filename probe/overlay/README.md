# Probe: an overlay surface that is always there

Not for merging. `host_probe.rs` asks a headless KWin what one full-screen layer surface can do: whose a point
of the screen is, who has the keyboard, which surface is above, what happens when a screen goes. No input is made.

`keyboard-interactivity.patch` is for the published sources of `gpui-fast` and `gpui-fast-linux` 0.1.24 (it fits
0.1.25 as well): `Window::set_keyboard_interactivity`. The probe does not build without it.

1. Copy both crates from the cargo registry to a folder, and there `patch -p0 < keyboard-interactivity.patch`.
2. Copy `host_probe.rs` to `crates/deck-app/examples/`, and add to the root `Cargo.toml`, without a commit:
   `[patch.crates-io]`, `gpui-fast = { path = "..." }`, `gpui-fast-linux = { path = "..." }`.
3. `cargo build -p rizzy-deck --example host_probe --features test-support`
4. `DECK_TEST_KWIN="--width 2560 --height 1440" crates/deck-input/tests/nested.sh .../host_probe`, and with
   `palette`, `order <folder for a picture>`, or `screens` (with `--output-count 2`).
