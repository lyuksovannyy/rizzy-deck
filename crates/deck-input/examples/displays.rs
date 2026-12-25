//! Lists the displays, and says where the pointer is.
//!
//! `cargo run -p deck-input --example displays`

fn main() -> deck_input::Result<()> {
    env_logger::init();
    for display in deck_input::displays()? {
        println!("{display:#?}");
    }
    match deck_input::pointer_position() {
        Ok(point) => println!("the pointer is at {}, {}", point.x, point.y),
        Err(error) => println!("{error}"),
    }
    Ok(())
}
