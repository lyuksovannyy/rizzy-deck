//! A calculator on the terminal: evaluates its arguments, or every line of standard input.
//!
//! `cargo run -p deck-math --example calc -- "10 km in mi"`

use std::io::{BufRead, Write};

use deck_math::{Session, evaluate};

fn main() -> std::io::Result<()> {
    let mut session = Session::new();
    let mut out = std::io::stdout().lock();
    let mut show = |line: &str| {
        let marker = if session.is_math_like(line) { ' ' } else { '?' };
        match evaluate(line, &mut session) {
            Ok(result) => writeln!(out, "{marker} {line} = {}", result.formatted),
            Err(error) => {
                let place = &line[error.span.start..error.span.end];
                writeln!(out, "{marker} {line}: {error} ({place:?})")
            }
        }
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.is_empty() {
        return show(&args.join(" "));
    }
    for line in std::io::stdin().lock().lines() {
        show(&line?)?;
    }
    Ok(())
}
