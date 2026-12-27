//! The program `tesseract`, version 4 or later.
//!
//! It gets the picture as a file on its input and answers with a table of words, so nothing is
//! written to the disk. On Windows and macOS this was not run yet.

use super::layout::{Line, Word};
use super::prepare::{Prepared, prepare};
use super::process::{Output, run};
use super::{
    Engine, EngineStatus, LanguageState, Languages, OcrError, TextReader, TextResult, advice,
};
use crate::language::{Language, Tag};
use crate::picture::Picture;
use crate::{Area, Cancel};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// How long reading may take.
const READ_LIMIT: Duration = Duration::from_secs(30);
/// How long a question about the program may take. The first one after a start reads from the disk.
const ASK_LIMIT: Duration = Duration::from_secs(10);
/// A word alone on its line that the program is less sure of was an icon or a line.
const LEAST_CONFIDENCE: f32 = 30.0;
/// The most characters of its messages that are passed on.
const MOST_DETAIL: usize = 200;

/// Reads text with Tesseract.
#[derive(Debug, Clone, Default)]
pub struct Tesseract {
    /// `None` to look for it each time.
    program: Option<PathBuf>,
}

impl Tesseract {
    /// The one that is installed, now or later.
    pub fn new() -> Self {
        Self::default()
    }

    /// The program at this path.
    pub fn at(program: PathBuf) -> Self {
        Self {
            program: Some(program),
        }
    }

    fn program(&self) -> Option<PathBuf> {
        self.program.clone().or_else(find)
    }

    fn missing(&self, languages: &[Tag]) -> OcrError {
        OcrError::EngineMissing {
            program: Engine::Tesseract.name().into(),
            how_to_get: advice(languages, false),
        }
    }

    /// The program, and the languages it has data for.
    fn look(&self, wanted: &[Tag], cancel: &Cancel) -> Result<(PathBuf, Vec<Tag>), OcrError> {
        let program = self.program().ok_or_else(|| self.missing(wanted))?;
        let deadline = Instant::now() + ASK_LIMIT;
        let output = run(&program, ["--list-langs"], Vec::new(), deadline, cancel)?;
        if !output.is_success {
            return Err(failure(&output));
        }
        Ok((program, languages(&output)))
    }
}

/// Where the program is. Its installer for Windows does not add it to the `PATH`.
fn find() -> Option<PathBuf> {
    let mut directories = deck_core::executables::directories();
    if cfg!(windows) {
        let bases = [("ProgramFiles", ""), ("LOCALAPPDATA", "Programs")];
        directories.extend(bases.iter().filter_map(|(variable, inside)| {
            let base = PathBuf::from(std::env::var_os(variable)?);
            Some(base.join(inside).join("Tesseract-OCR"))
        }));
    }
    deck_core::executables::find_in("tesseract", &directories)
}

/// Those in the answer to `--list-langs`: a title, then one on each line. Before version 5 it is on the
/// error output. Data for other things than languages is not in our table.
fn languages(output: &Output) -> Vec<Tag> {
    let text = [&output.stdout[..], b"\n", &output.stderr].concat();
    let text = String::from_utf8_lossy(&text);
    let installed: Vec<&str> = text.lines().map(str::trim).collect();
    let languages = Language::all().iter();
    let ready = languages.filter(|language| installed.contains(&language.tesseract));
    ready.map(|language| Tag::new(language.tag)).collect()
}

/// `tesseract 5.5.6`, or `tesseract v5.3.0.20221214`.
fn version(output: &Output) -> Option<String> {
    let text = [&output.stdout[..], b"\n", &output.stderr].concat();
    let text = String::from_utf8_lossy(&text);
    let mut versions = text
        .lines()
        .filter_map(|line| line.strip_prefix("tesseract "));
    Some(versions.next()?.trim().trim_start_matches('v').to_owned())
}

/// What went wrong, from the line that says so. The rest is about the settings.
fn failure(output: &Output) -> OcrError {
    let text = String::from_utf8_lossy(&output.stderr);
    let lines = || text.lines().map(str::trim).filter(|line| !line.is_empty());
    let line = (lines().find(|line| line.starts_with("Error")))
        .or_else(|| lines().next_back())
        .unwrap_or("Tesseract stopped without a message");
    OcrError::Failed {
        detail: line.chars().take(MOST_DETAIL).collect(),
    }
}

impl TextReader for Tesseract {
    fn engine(&self) -> Engine {
        Engine::Tesseract
    }

    fn status(&self) -> Result<EngineStatus, OcrError> {
        let cancel = Cancel::new();
        let (program, ready) = self.look(&[], &cancel)?;
        let deadline = Instant::now() + ASK_LIMIT;
        let output = run(&program, ["--version"], Vec::new(), deadline, &cancel)?;
        Ok(EngineStatus {
            engine: Engine::Tesseract,
            version: version(&output),
            ready,
        })
    }

    fn read(
        &self,
        picture: &Picture,
        languages: &Languages,
        cancel: &Cancel,
    ) -> Result<TextResult, OcrError> {
        let wanted = match languages {
            Languages::Chosen(languages) if !languages.is_empty() => languages,
            _ => return Err(OcrError::NoLanguageChosen),
        };
        let deadline = Instant::now() + READ_LIMIT;
        let (program, ready) = self.look(wanted, cancel)?;
        let (used, left_out) = sort_out(wanted, &ready)?;
        let mut prepared = prepare(picture.grey())?;
        let args = arguments(&used);
        let png = std::mem::take(&mut prepared.png);
        let output = run(&program, args, png, deadline, cancel)?;
        if !output.is_success {
            return Err(failure(&output));
        }
        Ok(TextResult {
            engine: Engine::Tesseract,
            lines: lines(&String::from_utf8_lossy(&output.stdout), &prepared),
            used,
            left_out,
        })
    }
}

/// The languages that can be read, and those that cannot.
#[expect(clippy::type_complexity, reason = "it is only taken apart")]
fn sort_out(
    wanted: &[Tag],
    ready: &[Tag],
) -> Result<(Vec<Tag>, Vec<(Tag, LanguageState)>), OcrError> {
    let status = EngineStatus {
        engine: Engine::Tesseract,
        version: None,
        ready: ready.to_vec(),
    };
    let (mut used, mut left_out) = (Vec::new(), Vec::new());
    for tag in wanted {
        match status.state(tag) {
            LanguageState::Ready if used.contains(tag) => {}
            LanguageState::Ready => used.push(tag.clone()),
            state => left_out.push((tag.clone(), state)),
        }
    }
    if !used.is_empty() {
        return Ok((used, left_out));
    }
    let missing = |(tag, state)| (state == LanguageState::Missing).then_some(tag);
    let missing: Vec<Tag> = left_out.into_iter().filter_map(missing).collect();
    Err(match missing.is_empty() {
        true => OcrError::LanguageUnsupported(wanted.to_vec()),
        false => OcrError::LanguageMissing {
            how_to_get: advice(&missing, true),
            languages: missing,
        },
    })
}

fn arguments(languages: &[Tag]) -> Vec<String> {
    // Only names from our table get here, never what somebody typed.
    let mut languages: Vec<&Language> = languages.iter().filter_map(Tag::language).collect();
    // The first one decides how the page is taken apart. The sort keeps the order of the others.
    languages.sort_by_key(|language| !language.is_dense());
    let codes: Vec<&str> = languages
        .iter()
        .map(|language| language.tesseract)
        .collect();
    let codes = codes.join("+");
    let args = [
        "-",
        "-",
        "-l",
        &codes,
        "--psm",
        "6",
        "--dpi",
        "300",
        "-c",
        "tessedit_create_tsv=1",
    ];
    args.map(str::to_owned).to_vec()
}

/// The words in Tesseract's table. Its columns are: level, page, block, paragraph, line, word, left,
/// top, width, height, confidence, text. Only the rows of level 5 are words.
fn lines(table: &str, prepared: &Prepared) -> Vec<Line> {
    let mut lines: Vec<Line> = Vec::new();
    let mut last = None;
    for row in table.lines() {
        let mut columns = row.splitn(12, '\t');
        let mut number = || columns.next()?.parse::<u32>().ok();
        let numbers: [Option<u32>; 10] = std::array::from_fn(|_| number());
        let [
            Some(5),
            Some(page),
            Some(block),
            Some(paragraph),
            Some(line),
            Some(_),
            Some(x),
            Some(y),
            Some(width),
            Some(height),
        ] = numbers
        else {
            continue;
        };
        let confidence = columns.next().and_then(|text| text.parse::<f32>().ok());
        let text = columns.next().unwrap_or_default().trim();
        if text.is_empty() {
            continue;
        }
        let area = Area {
            x,
            y,
            width,
            height,
        };
        let word = Word {
            text: text.to_owned(),
            area: prepared.original(area),
            confidence: confidence.filter(|confidence| *confidence >= 0.0),
        };
        let paragraph = (page, block, paragraph);
        match lines.last_mut() {
            Some(current) if last == Some((paragraph, line)) => current.words.push(word),
            _ => lines.push(Line {
                words: vec![word],
                starts_paragraph: last.is_none_or(|(before, _)| before != paragraph),
            }),
        }
        last = Some((paragraph, line));
    }
    drop_specks(lines)
}

/// Leaves out what are surely not words.
fn drop_specks(lines: Vec<Line>) -> Vec<Line> {
    let mut kept: Vec<Line> = Vec::with_capacity(lines.len());
    let mut starts_paragraph = false;
    for mut line in lines {
        starts_paragraph |= line.starts_paragraph;
        let is_speck = matches!(&line.words[..], [word]
            if word.confidence.is_some_and(|confidence| confidence < LEAST_CONFIDENCE));
        if !is_speck {
            line.starts_paragraph = std::mem::take(&mut starts_paragraph);
            kept.push(line);
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::GrayImage;

    fn output(stdout: &str, stderr: &str) -> Output {
        Output {
            is_success: true,
            stdout: stdout.into(),
            stderr: stderr.into(),
        }
    }

    fn tags(tags: &[&str]) -> Vec<Tag> {
        tags.iter().map(|tag| Tag::new(tag)).collect()
    }

    #[test]
    fn the_answers_of_different_versions_are_understood() {
        let new = "List of available languages in \"/usr/share/tessdata/\" (4):\nafr\nchi_sim\nosd\nscript/Latin\n";
        assert_eq!(languages(&output(new, "")), tags(&["af", "zh-Hans"]));
        let old = "List of available languages (2):\r\neng\r\nukr\r\n";
        assert_eq!(languages(&output("", old)), tags(&["en", "uk"]));
        assert_eq!(languages(&output("", "")), []);
        for (text, expected) in [
            ("tesseract 5.5.6\n leptonica-1.87.0\n", Some("5.5.6")),
            ("tesseract v5.3.0.20221214\n", Some("5.3.0.20221214")),
            ("something else", None),
        ] {
            assert_eq!(version(&output(text, "")).as_deref(), expected);
            assert_eq!(version(&output("", text)).as_deref(), expected);
        }
    }

    #[test]
    fn languages_that_are_not_there_are_left_out() {
        let ready = tags(&["en", "de"]);
        let (used, left_out) = sort_out(&tags(&["uk", "de", "tlh", "en", "de"]), &ready).unwrap();
        assert_eq!(used, tags(&["de", "en"]));
        let expected = [
            (Tag::new("uk"), LanguageState::Missing),
            (Tag::new("tlh"), LanguageState::Unsupported),
        ];
        assert_eq!(left_out, expected);
        let error = sort_out(&tags(&["uk", "tlh"]), &ready).unwrap_err();
        assert!(
            matches!(&error, OcrError::LanguageMissing { languages, .. } if *languages == tags(&["uk"]))
        );
        assert!(
            error
                .to_string()
                .starts_with("the data for Ukrainian is not installed: ")
        );
        let error = sort_out(&tags(&["tlh"]), &ready).unwrap_err();
        assert_eq!(error.to_string(), "tlh cannot be read");
    }

    #[test]
    fn chinese_and_japanese_are_first() {
        let args = arguments(&tags(&["en", "uk", "ja", "de"]));
        assert_eq!(args[3], "jpn+eng+ukr+deu");
    }

    #[test]
    fn the_table_of_words_becomes_lines() {
        let prepared = prepare(GrayImage::new(200, 100)).unwrap();
        let table = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n\
            1\t1\t0\t0\t0\t0\t0\t0\t620\t320\t-1\t\n\
            4\t1\t1\t1\t1\t0\t10\t10\t90\t30\t-1\t\n\
            5\t1\t1\t1\t1\t1\t10\t10\t60\t30\t96.5\tHello\n\
            5\t1\t1\t1\t1\t2\t100\t10\t60\t30\t41\tyou\t2\n\
            5\t1\t1\t1\t2\t1\t10\t70\t60\t30\t95\t \n\
            5\t1\t1\t2\t1\t1\t10\t70\t60\t30\t12\t|\n\
            5\t1\t1\t2\t2\t1\t10\t100\t60\t30\t29\ta\n\
            5\t1\t1\t2\t2\t2\t100\t100\t60\t30\t29\tb\n\
            5\t1\t1\tx\t2\t2\t100\t100\t60\t30\t29\tbroken\n\
            5\t1\t1\n";
        let lines = lines(table, &prepared);
        let texts: Vec<String> = lines.iter().map(Line::text).collect();
        assert_eq!(texts, ["Hello you\t2", "a b"]);
        assert!(lines[0].starts_paragraph);
        assert!(lines[1].starts_paragraph, "the one before it was left out");
        let word = &lines[0].words[1];
        assert_eq!(word.confidence, Some(41.0));
        let area = Area {
            x: 30,
            y: 0,
            width: 20,
            height: 10,
        };
        assert_eq!(word.area, area);
    }

    #[test]
    fn only_the_reason_of_a_failure_is_passed_on() {
        let detail = |stderr: &str| match failure(&output("", stderr)) {
            OcrError::Failed { detail } => detail,
            other => panic!("{other:?}"),
        };
        let text = "Warning: x\nError opening data file y\nPlease make sure\n";
        assert_eq!(detail(text), "Error opening data file y");
        assert_eq!(detail("a\nb\n\n"), "b");
        assert_eq!(detail(&"\u{e4}".repeat(999)).chars().count(), MOST_DETAIL);
        assert!(!detail("").is_empty());
    }
}
