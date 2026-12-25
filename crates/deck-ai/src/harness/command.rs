//! Command lines the user writes.

/// Split a command line into the program and its arguments.
///
/// Single and double quotes group words, and `\"` and `\\` work inside double quotes. Elsewhere a
/// backslash is an ordinary character, so that Windows paths can be written as they are.
pub(crate) fn split(line: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                let word = word.get_or_insert_default();
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(c) => word.push(c),
                        None => return Err("a single quote is not closed".to_owned()),
                    }
                }
            }
            '"' => {
                let word = word.get_or_insert_default();
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') if matches!(chars.peek(), Some('"' | '\\')) => {
                            word.extend(chars.next());
                        }
                        Some(c) => word.push(c),
                        None => return Err("a double quote is not closed".to_owned()),
                    }
                }
            }
            c if c.is_whitespace() => words.extend(word.take()),
            c => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    Ok(words)
}

/// Replace `{name}` with its value for every pair. Values are not searched again.
pub(crate) fn fill(template: &str, values: &[(&str, &str)]) -> String {
    let mut out = String::new();
    let mut rest = template;
    'next: while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        for (name, value) in values {
            let end = rest[1..]
                .strip_prefix(name)
                .and_then(|r| r.strip_prefix('}'));
            if let Some(end) = end {
                out.push_str(value);
                rest = end;
                continue 'next;
            }
        }
        out.push('{');
        rest = &rest[1..];
    }
    out + rest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_like_a_shell_would() {
        let ok = |line: &str| split(line).unwrap();
        assert_eq!(ok("  llm -m  x "), ["llm", "-m", "x"]);
        assert_eq!(
            ok(r#""C:\Program Files\x.exe" C:\a 'b "c' d"e f"g"#),
            [r"C:\Program Files\x.exe", r"C:\a", r#"b "c"#, "de fg"]
        );
        assert_eq!(ok(r#"a "" "q\"\\" "#), ["a", "", r#"q"\"#]);
        assert!(ok(" ").is_empty());
        assert!(split("a 'b").is_err() && split("a \"b").is_err());
    }

    #[test]
    fn values_are_inserted_once() {
        let values = [("prompt", "use {model} {"), ("model", "m")];
        assert_eq!(
            fill("-p={prompt} {model}{x} {", &values),
            "-p=use {model} { m{x} {"
        );
    }
}
