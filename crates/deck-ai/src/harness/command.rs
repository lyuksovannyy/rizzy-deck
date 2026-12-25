//! Command lines the user writes.

/// Split a command line into the program and its arguments.
///
/// Single and double quotes group words, and `\"` and `\\` work inside double quotes. Elsewhere a
/// backslash is an ordinary character, so that Windows paths can be written as they are.
///
/// The rules are the same on every OS and for every field where the user writes a command line.
pub fn split_command_line(line: &str) -> Result<Vec<String>, String> {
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

/// The line that [`split_command_line`] makes these words of.
pub fn join_command_line(words: &[String]) -> String {
    let quoted = words.iter().map(|word| {
        let plain = |c: char| !c.is_whitespace() && !matches!(c, '"' | '\'');
        if !word.is_empty() && word.chars().all(plain) {
            word.clone()
        } else if !word.contains('\'') {
            format!("'{word}'")
        } else {
            format!("\"{}\"", word.replace('\\', "\\\\").replace('"', "\\\""))
        }
    });
    quoted.collect::<Vec<_>>().join(" ")
}

/// Check the command line of a [`CommandConfig`](crate::CommandConfig), and split it.
///
/// What was asked must not become a part of a shell's code: a question, or a page pasted into one,
/// could then run commands. An argument beside the code is fine: `sh -c 'llm "$1"' sh {prompt}`.
pub fn check_command_line(line: &str) -> Result<Vec<String>, String> {
    let words = split_command_line(line)?;
    if words.is_empty() {
        return Err("the command is empty".to_owned());
    }
    let holds_text = |word: &String| word.contains("{prompt}") || word.contains("{system}");
    if shell_code(&words).iter().any(holds_text) {
        return Err(
            "{prompt} and {system} must not be part of a shell command, because the text would run \
             as code; leave {prompt} out, and read the question from the standard input"
                .to_owned(),
        );
    }
    Ok(words)
}

/// The words that a shell, on this computer or another one, runs as code.
fn shell_code(words: &[String]) -> &[String] {
    // Also behind a launcher, such as `env bash -c`.
    for (at, word) in words.iter().enumerate() {
        let name = word
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or_default()
            .to_lowercase();
        let rest = &words[at + 1..];
        match name.strip_suffix(".exe").unwrap_or(&name) {
            "sh" | "bash" | "zsh" | "dash" | "ash" | "ksh" | "fish" | "busybox" => {
                let is_code = |word: &String| {
                    (word.starts_with('-') && !word.starts_with("--") && word.contains('c'))
                        || word.starts_with("--command")
                };
                let Some(option) = rest.iter().position(is_code) else {
                    continue;
                };
                // The code is the first word that is not another option, or `--command=code`.
                let after = &rest[option + 1..];
                let code = after.iter().position(|word| !word.starts_with('-'));
                let end = code.map_or(rest.len(), |code| option + code + 2);
                return &rest[option..end];
            }
            "cmd" => return rest,
            "powershell" | "pwsh" => {
                let runs_file = |word: &String| {
                    let word = word.to_lowercase();
                    word.len() > 1 && "-file".starts_with(&word)
                };
                match rest.iter().position(runs_file) {
                    Some(file) => return &rest[..file],
                    None => return rest,
                }
            }
            // It joins all words and gives them to the shell over there.
            "ssh" => return rest,
            _ => {}
        }
    }
    &[]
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
        let ok = |line: &str| split_command_line(line).unwrap();
        assert_eq!(ok("  llm -m  x "), ["llm", "-m", "x"]);
        assert_eq!(
            ok(r#""C:\Program Files\x.exe" C:\a 'b "c' d"e f"g"#),
            [r"C:\Program Files\x.exe", r"C:\a", r#"b "c"#, "de fg"]
        );
        assert_eq!(ok(r#"a "" "q\"\\" "#), ["a", "", r#"q"\"#]);
        assert!(ok(" ").is_empty());
        assert!(split_command_line("a 'b").is_err() && split_command_line("a \"b").is_err());
    }

    #[test]
    fn values_are_inserted_once() {
        let values = [("prompt", "use {model} {"), ("model", "m")];
        assert_eq!(
            fill("-p={prompt} {model}{x} {", &values),
            "-p=use {model} { m{x} {"
        );
    }

    #[test]
    fn there_and_back() {
        for words in [
            vec![],
            vec!["--effort", "low"],
            vec!["--prompt", "two words", ""],
            vec!["it's", "a 'quote' here", "both ' and \""],
            vec![
                r"C:\tools\llm.exe",
                r"C:\My tools\it's\",
                r"a\ b",
                r"\",
                r#"\""#,
            ],
        ] {
            let words: Vec<String> = words.into_iter().map(str::to_owned).collect();
            let line = join_command_line(&words);
            assert_eq!(split_command_line(&line).unwrap(), words, "{line}");
        }
    }

    #[test]
    fn a_question_never_becomes_code() {
        for line in [
            "sh -c 'llm {prompt}'",
            "/bin/bash -lc \"tool '{prompt}'\"",
            "bash -c -- 'x {prompt}'",
            "env A=1 zsh -c {prompt}",
            "fish --command='llm {prompt}'",
            "bash -c 'llm -s {system}'",
            r"C:\Windows\System32\cmd.exe /c llm {prompt}",
            "powershell -Command llm {prompt}",
            "pwsh.exe llm {prompt}",
            "ssh box llm {prompt}",
        ] {
            let error = check_command_line(line).unwrap_err();
            assert!(error.contains("shell command"), "{line}: {error}");
        }
        for line in [
            "llm {prompt}",
            "llm -c {prompt}",
            "sh -c 'llm | tee log'",
            "sh -c 'llm \"$1\"' sh {prompt}",
            "sh ask.sh {prompt}",
            "powershell -File ask.ps1 {prompt}",
            "bash -c 'llm -m {model}'",
        ] {
            assert!(check_command_line(line).is_ok(), "{line}");
        }
        assert!(check_command_line("  ").is_err());
        assert!(check_command_line("'open").is_err());
    }
}
