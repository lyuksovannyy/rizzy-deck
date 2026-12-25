//! Command line arguments as one line of text.

/// Splits a line at its spaces. Quotes keep words together, and a backslash takes the next
/// character as it is, except on Windows, where it is a part of paths.
pub fn split(line: &str) -> Result<Vec<String>, &'static str> {
    let mut args = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(open), c) if c == open => quote = None,
            (Some('\''), c) => word.get_or_insert_default().push(c),
            (_, '\\') if !cfg!(windows) => {
                let next = chars
                    .next()
                    .ok_or("There is nothing after the last backslash.")?;
                word.get_or_insert_default().push(next);
            }
            (Some(_), c) => word.get_or_insert_default().push(c),
            (None, '"' | '\'') => {
                word.get_or_insert_default();
                quote = Some(c);
            }
            (None, c) if c.is_whitespace() => args.extend(word.take()),
            (None, c) => word.get_or_insert_default().push(c),
        }
    }
    if quote.is_some() {
        return Err("A quote is not closed.");
    }
    args.extend(word);
    Ok(args)
}

/// The line that [`split`] makes these arguments of.
pub fn join(args: &[String]) -> String {
    let quoted = args.iter().map(|arg| {
        let plain = |c: char| !c.is_whitespace() && !matches!(c, '"' | '\'' | '\\');
        if !arg.is_empty() && arg.chars().all(plain) {
            arg.clone()
        } else if !arg.contains('\'') {
            format!("'{arg}'")
        } else if cfg!(windows) {
            format!("\"{arg}\"")
        } else {
            format!("\"{}\"", arg.replace('\\', "\\\\").replace('"', "\\\""))
        }
    });
    quoted.collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_and_back() {
        for args in [
            vec![],
            vec!["--effort", "low"],
            vec!["--prompt", "two words", ""],
            vec!["it's", "a 'quote' here"],
        ] {
            let args: Vec<String> = args.into_iter().map(str::to_owned).collect();
            assert_eq!(split(&join(&args)).unwrap(), args);
        }
        assert_eq!(split("  a  'b c'd ").unwrap(), ["a", "b cd"]);
        assert!(split("'open").is_err());
    }
}
