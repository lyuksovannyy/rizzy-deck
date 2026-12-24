//! Lists the displays.
//!
//! `cargo run -p deck-input --example displays`

fn main() -> deck_input::Result<()> {
    env_logger::init();
    for display in deck_input::displays()? {
        println!("{display:#?}");
    }
    Ok(())
}
