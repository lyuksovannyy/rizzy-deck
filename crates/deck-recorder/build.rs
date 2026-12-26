//! Tells the crate how much it is optimized, as a recording is slow without that.

fn main() {
    let level = std::env::var("OPT_LEVEL").unwrap_or_default();
    println!("cargo::rustc-env=DECK_OPT_LEVEL={level}");
    println!("cargo::rerun-if-changed=build.rs");
}
