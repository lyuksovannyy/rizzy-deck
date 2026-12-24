//! Sends input for real, to whatever has the focus.
//!
//! ```text
//! cargo run -p deck-input --example simulate -- move 0.5 0.5        a part of the primary display
//! cargo run -p deck-input --example simulate -- move 0.5 0.5 DP-2   ... of another one
//! cargo run -p deck-input --example simulate -- by 40 -10           in mouse units
//! cargo run -p deck-input --example simulate -- scroll 0 3
//! cargo run -p deck-input --example simulate -- click right
//! cargo run -p deck-input --example simulate -- press Ctrl+Shift+T
//! cargo run -p deck-input --example simulate -- type "Привет, 世界"
//! ```
//!
//! `DECK_INPUT_OPTIONS` takes `SimulatorOptions` as JSON, for example
//! `{"text": {"method": "clipboard_paste"}}`. Pressing and typing wait `DECK_INPUT_WAIT` seconds
//! first (2 by default), to focus the right window.

use deck_input::{DisplaySelector, Position, SimulatorOptions, open_simulator};
use std::time::Duration;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    env_logger::init();
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let options: SimulatorOptions = match std::env::var("DECK_INPUT_OPTIONS") {
        Ok(json) => serde_json::from_str(&json)?,
        Err(_) => SimulatorOptions::default(),
    };
    let mut input = open_simulator(options)?;
    println!("backend: {}", input.backend());
    let wait = || -> Result<(), std::num::ParseFloatError> {
        let seconds = std::env::var("DECK_INPUT_WAIT").map_or(Ok(2.0), |s| s.parse())?;
        std::thread::sleep(Duration::try_from_secs_f64(seconds).unwrap_or_default());
        Ok(())
    };
    match arguments[..] {
        ["move", x, y, ref display @ ..] => {
            let selector = match display {
                [name] => DisplaySelector::Named(name.to_string()),
                _ => DisplaySelector::Primary,
            };
            let (x, y) = (x.parse()?, y.parse()?);
            input.move_abs(&selector, Position::Fraction { x, y })?;
        }
        ["by", x, y] => input.move_rel(x.parse()?, y.parse()?)?,
        ["scroll", x, y] => input.scroll(x.parse()?, y.parse()?)?,
        ["click", button] => input.button_click(button.parse()?)?,
        ["press", shortcut] => {
            wait()?;
            input.shortcut(shortcut.parse()?)?;
        }
        ["type", text] => {
            wait()?;
            input.type_text(text)?;
        }
        _ => return Err("see the comment at the top of examples/simulate.rs".into()),
    }
    // The devices go away with this process, and the desktop needs a moment to read the last event.
    std::thread::sleep(Duration::from_millis(100));
    Ok(())
}
