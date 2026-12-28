//! The program `tesseract`, version 4 or later.
//!
//! It gets the picture as a file on its input and answers with a table of words, so nothing is
//! written to the disk. On Windows and macOS this was not run yet.
//!
//! It is first told that there is one block of text, which is best for a part of a screen. If that gives
//! little, it is asked to find the blocks itself, and the better answer counts.

use super::layout::{Line, Word};
use super::prepare::{Prepared, prepare};
use super::process::{Output, run};
use super::tessdata::{self, DownloadError, Folders, SOURCE};
use super::{
    Engine, EngineStatus, LanguageState, Languages, OcrError, READ_LIMIT, TextReader, TextResult,
    advice,
};
use crate::language::{Language, Tag};
use crate::picture::Picture;
use crate::{Area, Cancel};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a question about the program may take. The first one after a start reads from the disk.
const ASK_LIMIT: Duration = Duration::from_secs(10);
/// A word alone on its line that the program is less sure of was an icon or a line.
const LEAST_CONFIDENCE: f32 = 30.0;
/// If it is less sure than this on average, it is asked again in another way.
const GOOD_CONFIDENCE: f32 = 60.0;
/// The most characters of its messages that are passed on.
const MOST_DETAIL: usize = 200;

/// How Tesseract is to take a page apart (`--psm`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    /// It is one block of text.
    OneBlock = 6,
    /// It has blocks that are to be found, such as columns.
    Blocks = 3,
}

/// Reads text with Tesseract.
#[derive(Debug, Clone, Default)]
pub struct Tesseract {
    /// `None` to look for it each time.
    program: Option<PathBuf>,
    /// Where the data is that this application gets itself; `None` if it gets none.
    folders: Option<Folders>,
    /// Where it gets it, instead of [`SOURCE`].
    source: Option<String>,
}

/// What is there of Tesseract.
struct Installed {
    program: PathBuf,
    /// The languages that it finds the data of itself.
    system: Vec<Tag>,
    /// Those that are in the folder of this application.
    own: Vec<Tag>,
    /// Where Tesseract has its data, if it says so.
    folder: Option<PathBuf>,
}

impl Installed {
    fn ready(&self) -> Vec<Tag> {
        let is_there = |tag: &Tag| self.system.contains(tag) || self.own.contains(tag);
        let all = Language::all()
            .iter()
            .map(|language| Tag::new(language.tag));
        all.filter(is_there).collect()
    }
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
            ..Self::default()
        }
    }

    /// Lets it [download](TextReader::download) data for languages into a folder "tessdata" in `data`. In
    /// `cache` it puts together what comes from there and from the system, as Tesseract looks into one
    /// folder only.
    pub fn with_folders(self, data: &Path, cache: &Path) -> Self {
        Self {
            folders: Some(Folders::new(data, cache)),
            ..self
        }
    }

    #[cfg(all(test, unix))]
    pub(super) fn with_source(self, source: String) -> Self {
        Self {
            source: Some(source),
            ..self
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

    /// The program, and the languages there is data for.
    fn look(&self, wanted: &[Tag], cancel: &Cancel) -> Result<Installed, OcrError> {
        let program = self.program().ok_or_else(|| self.missing(wanted))?;
        let deadline = Instant::now() + ASK_LIMIT;
        let output = run(&program, ["--list-langs"], Arc::default(), deadline, cancel)?;
        let own = self.folders.as_ref().map_or_else(Vec::new, Folders::own);
        // One that has no data at all may take this for a failure.
        if !output.is_success && own.is_empty() {
            return Err(failure(&output));
        }
        Ok(Installed {
            system: languages(&output),
            own,
            folder: folder(&output),
            program,
        })
    }

    /// The folder to look for these languages in, unless it is where Tesseract looks anyway.
    fn data_for(&self, used: &[Tag], installed: &Installed) -> Result<Option<PathBuf>, OcrError> {
        let is_all_in = |there: &[Tag]| used.iter().all(|tag| there.contains(tag));
        let Some(folders) = &self.folders else {
            return Ok(None);
        };
        if is_all_in(&installed.system) {
            return Ok(None);
        }
        if is_all_in(&installed.own) {
            return Ok(Some(folders.own.clone()));
        }
        let together = folders.together(used, installed.folder.as_deref(), &installed.program);
        together.map(Some).map_err(|error| OcrError::Failed {
            detail: format!("the data of the languages could not be put together: {error}"),
        })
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

/// The folder in `List of available languages in "/usr/share/tessdata/" (5):`. Version 4 does not say it.
fn folder(output: &Output) -> Option<PathBuf> {
    let text = [&output.stdout[..], b"\n", &output.stderr].concat();
    let text = String::from_utf8_lossy(&text);
    let title = text.lines().find(|line| line.starts_with("List of"))?;
    let (_, rest) = title.split_once(" in \"")?;
    let (folder, _) = rest.rsplit_once('"')?;
    Some(folder.into())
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
    fn status(&self) -> Result<EngineStatus, OcrError> {
        let cancel = Cancel::new();
        let installed = self.look(&[], &cancel)?;
        let deadline = Instant::now() + ASK_LIMIT;
        let program = &installed.program;
        let output = run(program, ["--version"], Arc::default(), deadline, &cancel)?;
        Ok(EngineStatus {
            engines: vec![(Engine::Tesseract, version(&output))],
            ready: installed.ready(),
            finds_languages: false,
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
        let installed = self.look(wanted, cancel)?;
        let (used, left_out) = sort_out(wanted, &installed.ready(), true)?;
        let data = self.data_for(&used, &installed)?;
        let prepared = prepare(picture.grey())?;
        let pass = |page| {
            let mut args = arguments(&used, page);
            if let Some(data) = &data {
                args.extend(["--tessdata-dir".into(), data.into()]);
            }
            let png = prepared.png.clone();
            let output = run(&installed.program, args, png, deadline, cancel)?;
            match output.is_success {
                true => Ok(lines(&String::from_utf8_lossy(&output.stdout), &prepared)),
                false => Err(failure(&output)),
            }
        };
        let first = pass(Page::OneBlock)?;
        let lines = match is_good(&first) {
            true => first,
            false => better(first, pass(Page::Blocks))?,
        };
        Ok(TextResult {
            engines: vec![Engine::Tesseract],
            lines,
            used,
            left_out,
        })
    }

    fn download_size(&self, language: &Tag) -> Option<u64> {
        self.folders.as_ref()?;
        tessdata::published(language).map(|file| file.size)
    }

    fn download(
        &self,
        language: &Tag,
        progress: &mut dyn FnMut(u64),
        cancel: &Cancel,
    ) -> Result<(), DownloadError> {
        let folders = self.folders.as_ref().ok_or(DownloadError::NotOffered)?;
        let source = self.source.as_deref().unwrap_or(SOURCE);
        folders.download(source, language, progress, cancel)
    }
}

/// Whether an answer needs no other one.
fn is_good(lines: &[Line]) -> bool {
    let words = lines.iter().flat_map(|line| &line.words);
    // A word without a number is as sure as it can be told.
    let sure: Vec<f32> = words.map(|word| word.confidence.unwrap_or(100.0)).collect();
    !sure.is_empty() && sure.iter().sum::<f32>() / sure.len() as f32 >= GOOD_CONFIDENCE
}

/// The answer with more words that are likely right. The first one is still there if the second fails.
fn better(first: Vec<Line>, second: Result<Vec<Line>, OcrError>) -> Result<Vec<Line>, OcrError> {
    let sure = |lines: &[Line]| {
        let words = lines.iter().flat_map(|line| &line.words);
        words.filter(|word| !word.is_doubtful()).count()
    };
    match second {
        Ok(second) if first.is_empty() || sure(&second) > sure(&first) => Ok(second),
        Err(error) if first.is_empty() || error == OcrError::Cancelled => Err(error),
        _ => Ok(first),
    }
}

/// The languages that can be read, and those that cannot. An error if that is none, with how to get them;
/// that depends on whether Tesseract is there.
#[expect(clippy::type_complexity, reason = "it is only taken apart")]
pub(super) fn sort_out(
    wanted: &[Tag],
    ready: &[Tag],
    has_tesseract: bool,
) -> Result<(Vec<Tag>, Vec<(Tag, LanguageState)>), OcrError> {
    let status = EngineStatus {
        engines: Vec::new(),
        ready: ready.to_vec(),
        finds_languages: false,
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
            how_to_get: advice(&missing, has_tesseract),
            languages: missing,
        },
    })
}

fn arguments(languages: &[Tag], page: Page) -> Vec<OsString> {
    // Only names from our table get here, never what somebody typed.
    let mut languages: Vec<&Language> = languages.iter().filter_map(Tag::language).collect();
    // The first one decides how the page is taken apart. The sort keeps the order of the others.
    languages.sort_by_key(|language| !language.is_dense());
    let codes: Vec<&str> = languages
        .iter()
        .map(|language| language.tesseract)
        .collect();
    let codes = codes.join("+");
    let page = (page as u8).to_string();
    let args = [
        "-",
        "-",
        "-l",
        &codes,
        "--psm",
        &page,
        "--dpi",
        "300",
        "-c",
        "tessedit_create_tsv=1",
    ];
    args.into_iter().map(OsString::from).collect()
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
        assert_eq!(
            folder(&output(new, "")),
            Some("/usr/share/tessdata/".into())
        );
        assert_eq!(folder(&output("", old)), None);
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
        let (used, left_out) =
            sort_out(&tags(&["uk", "de", "tlh", "en", "de"]), &ready, true).unwrap();
        assert_eq!(used, tags(&["de", "en"]));
        let expected = [
            (Tag::new("uk"), LanguageState::Missing),
            (Tag::new("tlh"), LanguageState::Unsupported),
        ];
        assert_eq!(left_out, expected);
        let error = sort_out(&tags(&["uk", "tlh"]), &ready, true).unwrap_err();
        assert!(
            matches!(&error, OcrError::LanguageMissing { languages, .. } if *languages == tags(&["uk"]))
        );
        assert!(
            error
                .to_string()
                .starts_with("the data for Ukrainian is not installed: ")
        );
        let error = sort_out(&tags(&["tlh"]), &ready, true).unwrap_err();
        assert_eq!(error.to_string(), "tlh cannot be read");
    }

    #[test]
    fn chinese_and_japanese_are_first() {
        let args = arguments(&tags(&["en", "uk", "ja", "de"]), Page::OneBlock);
        assert_eq!(args[3], "jpn+eng+ukr+deu");
        assert_eq!(args[5], "6");
        assert_eq!(arguments(&tags(&["en"]), Page::Blocks)[5], "3");
    }

    #[test]
    fn the_answer_with_more_sure_words_counts() {
        let answer = |sure: &[f32]| -> Vec<Line> {
            let area = Area {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            };
            let word = |confidence: &f32| Word {
                text: "x".into(),
                area,
                confidence: Some(*confidence),
            };
            let line = |confidence| Line {
                words: vec![word(confidence)],
                starts_paragraph: false,
            };
            sure.iter().map(line).collect()
        };
        assert!(is_good(&answer(&[90.0, 31.0])));
        assert!(!is_good(&answer(&[90.0, 20.0])) && !is_good(&[]));
        let (poor, fine) = (answer(&[90.0, 10.0]), answer(&[70.0, 70.0]));
        assert!(better(poor.clone(), Ok(fine.clone())) == Ok(fine.clone()));
        assert!(better(fine.clone(), Ok(poor.clone())) == Ok(fine));
        // Something is better than nothing, but not than being told to stop.
        assert!(better(Vec::new(), Ok(answer(&[10.0]))) == Ok(answer(&[10.0])));
        assert!(better(poor.clone(), Err(OcrError::TimedOut)) == Ok(poor.clone()));
        assert_eq!(
            better(Vec::new(), Err(OcrError::TimedOut)),
            Err(OcrError::TimedOut)
        );
        assert_eq!(
            better(poor, Err(OcrError::Cancelled)),
            Err(OcrError::Cancelled)
        );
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
