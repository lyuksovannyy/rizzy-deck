//! Adding files and folders to a board.

use super::SoundboardPage;
use super::look::Named as _;
use crate::bridge;
use crate::services::sentence;
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::icon;
use deck_core::flume::{self, Receiver, Sender};
use deck_soundboard::decode::{self, DecodeError};
use deck_soundboard::{BoardId, LibraryError, SoundId, Soundboard};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::progress::Progress;
use gpui_kit::*;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// How deep folders are searched for sounds.
const MAX_DEPTH: usize = 8;
/// Errors listed before the rest is only counted.
const SHOWN_ERRORS: usize = 4;

/// What an import says about its progress.
enum News {
    /// How many files there are.
    Found(usize),
    /// This file is being read.
    Reading(String),
    /// A file became this sound.
    Added(SoundId),
    Failed(Failure),
    /// A bundle became this board.
    Opened(BoardId),
    /// One of those that were found is over, however it went.
    Finished,
    Done,
}

/// Files to add, for the thread that does it.
struct Batch {
    board: BoardId,
    paths: Vec<PathBuf>,
    cancelled: Arc<AtomicBool>,
}

/// Adds files, one batch after the other. All of them are still added when the page goes away.
#[derive(Clone)]
pub(super) struct Imports(Sender<Batch>);

impl Imports {
    fn new(pad: Soundboard, cx: &App) -> (Self, Receiver<News>) {
        let (batches, queue) = flume::unbounded::<Batch>();
        let (news, inbox) = flume::unbounded();
        cx.background_executor()
            .spawn(async move {
                // Ends with the page, once nothing is left to add.
                while let Ok(batch) = queue.recv_async().await {
                    // Fails when the page is gone, and nobody is left to read it.
                    work(&pad, batch, |message| drop(news.send(message)));
                }
            })
            .detach();
        (Self(batches), inbox)
    }
}

/// A file that was not added.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Failure {
    pub name: String,
    pub reason: String,
}

/// An import that runs, or what is left to say about the last one.
#[derive(Default)]
pub(super) struct Import {
    pub total: usize,
    pub done: usize,
    /// The file that is being read; `None` when it is over.
    pub current: Option<SharedString>,
    pub failures: Vec<Failure>,
    /// How many batches are not over yet.
    batches: usize,
    cancelled: Arc<AtomicBool>,
}

impl Import {
    fn on_news(&mut self, news: &News) {
        match news {
            News::Found(count) => (self.total, self.done) = (*count, 0),
            News::Reading(name) => self.current = Some(name.clone().into()),
            News::Failed(failure) => self.failures.push(failure.clone()),
            News::Finished => self.done += 1,
            News::Done => {
                self.batches = self.batches.saturating_sub(1);
                (self.total, self.done) = (0, 0);
                self.current = (self.batches > 0).then(SharedString::default);
            }
            News::Added(_) | News::Opened(_) => {}
        }
    }
}

/// Whether the file has an extension that sounds have.
fn is_sound(path: &Path) -> bool {
    let extension = path.extension().and_then(|e| e.to_str());
    extension.is_some_and(|extension| {
        let mut known = decode::EXTENSIONS.iter();
        known.any(|known| extension.eq_ignore_ascii_case(known))
    })
}

/// Whether the folder is a board that was exported.
pub(super) fn is_bundle(path: &Path) -> bool {
    path.is_dir() && path.join("board.json").is_file() && path.join("sounds").is_dir()
}

/// The sounds in a folder and the folders in it, by name.
fn sounds_in(folder: &Path, depth: usize, found: &mut Vec<PathBuf>) -> std::io::Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(folder)?.filter_map(Result::ok).collect();
    entries.sort_by_key(|entry| entry.file_name().to_string_lossy().to_lowercase());
    for entry in entries {
        let path = entry.path();
        // A link to a folder is not followed: it may lead back here.
        let is_folder = entry.file_type().is_ok_and(|kind| kind.is_dir());
        if is_folder {
            if depth > 0 {
                // One folder that cannot be read does not spoil the others.
                let _ = sounds_in(&path, depth - 1, found);
            }
        } else if is_sound(&path) {
            found.push(path);
        }
    }
    Ok(())
}

fn name_of(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
}

/// Why a file was not added, for a line that begins with its name.
fn why(error: &LibraryError) -> String {
    use std::io::ErrorKind;
    let from_disk = |source: &std::io::Error| match source.kind() {
        ErrorKind::NotFound => "The file is not there any more.".to_owned(),
        ErrorKind::PermissionDenied => "You may not read this file.".to_owned(),
        _ => sentence(&source.to_string()),
    };
    match error {
        LibraryError::Decode(DecodeError::Unsupported { .. }) => {
            "This is not a sound file that can be played. Use MP3, WAV, AIFF, FLAC, Ogg, Opus or M4A."
                .to_owned()
        }
        LibraryError::Decode(DecodeError::Damaged { reason, .. }) => {
            format!("The file is damaged: {reason}.")
        }
        LibraryError::Decode(DecodeError::Empty(_)) => "There is no sound in it.".to_owned(),
        LibraryError::Io { source, .. }
        | LibraryError::Decode(DecodeError::Io { source, .. }) => from_disk(source),
        error => sentence(&error.to_string()),
    }
}

/// Imports everything, on a thread that may take its time.
fn work(pad: &Soundboard, batch: Batch, tell: impl Fn(News)) {
    let Batch {
        board,
        paths,
        cancelled,
    } = batch;
    let mut files = Vec::new();
    let mut bundles = Vec::new();
    for path in paths {
        if cancelled.load(Ordering::Relaxed) {
            break;
        }
        if is_bundle(&path) {
            bundles.push(path);
        } else if path.is_dir() {
            let before = files.len();
            let reason = match sounds_in(&path, MAX_DEPTH, &mut files) {
                Err(error) => sentence(&error.to_string()),
                Ok(()) if files.len() == before => {
                    "There are no sound files in this folder.".into()
                }
                Ok(()) => continue,
            };
            let name = name_of(&path);
            tell(News::Failed(Failure { name, reason }));
        } else {
            files.push(path);
        }
    }
    tell(News::Found(files.len() + bundles.len()));
    for path in bundles {
        if cancelled.load(Ordering::Relaxed) {
            break;
        }
        let name = name_of(&path);
        tell(News::Reading(name.clone()));
        match pad.import_board(&path) {
            Ok(imported) => {
                for skipped in imported.skipped {
                    tell(News::Failed(Failure {
                        name: skipped.name,
                        reason: skipped.reason,
                    }));
                }
                tell(News::Opened(imported.board));
            }
            Err(error) => {
                let reason = why(&error);
                tell(News::Failed(Failure { name, reason }));
            }
        }
        tell(News::Finished);
    }
    for path in files {
        if cancelled.load(Ordering::Relaxed) {
            break;
        }
        let name = name_of(&path);
        tell(News::Reading(name.clone()));
        for result in pad.import_files(&board, [&path]) {
            tell(match result {
                Ok(id) => News::Added(id),
                Err(error) => {
                    let reason = why(&error);
                    let name = name.clone();
                    News::Failed(Failure { name, reason })
                }
            });
        }
        tell(News::Finished);
    }
    tell(News::Done);
}

impl SoundboardPage {
    /// Adds files, folders of files, and exported boards. The sounds go to the open board.
    pub fn import(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if let Some(board) = self.board_id().filter(|_| !paths.is_empty()) {
            self.import_to(board, paths, cx);
        }
    }

    /// Starts what adds files.
    pub(super) fn open_imports(&mut self, pad: &Soundboard, cx: &mut Context<Self>) {
        let (imports, inbox) = Imports::new(pad.clone(), cx);
        self.imports = Some(imports);
        self.import_news = Some(bridge::deliver(inbox, cx, |this, news, cx| {
            for news in news {
                this.on_import(news, cx);
            }
            cx.notify();
        }));
    }

    fn import_to(&mut self, board: BoardId, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let Some(imports) = &self.imports else { return };
        let import = self.import.get_or_insert_default();
        if import.batches == 0 {
            // What was left to say about the last one.
            *import = Import {
                current: Some(SharedString::default()),
                ..Import::default()
            };
        } else if import.cancelled.load(Ordering::Relaxed) {
            // Only what came before was cancelled.
            import.cancelled = Arc::default();
        }
        import.batches += 1;
        // The queue ends only with its last sender.
        let _ = imports.0.send(Batch {
            board,
            paths,
            cancelled: import.cancelled.clone(),
        });
        cx.notify();
    }

    fn on_import(&mut self, news: News, cx: &mut Context<Self>) {
        let Some(import) = &mut self.import else {
            return;
        };
        import.on_news(&news);
        match news {
            News::Added(id) => {
                self.select_soon = Some(id);
                // The library may have told of the sound before this did.
                self.select_new(cx);
            }
            News::Opened(board) => self.open_board(&board),
            News::Done if import.batches == 0 && import.failures.is_empty() => self.import = None,
            _ => {}
        }
    }

    fn stop_import(&mut self, cx: &mut Context<Self>) {
        if let Some(import) = &self.import {
            import.cancelled.store(true, Ordering::Relaxed);
        }
        cx.notify();
    }

    /// Asks for files.
    pub(super) fn choose_files(&mut self, cx: &mut Context<Self>) {
        self.choose(
            PathPromptOptions {
                files: true,
                directories: false,
                multiple: true,
                prompt: Some("Add".into()),
            },
            cx,
            |this, paths, cx| this.import(paths, cx),
        );
    }

    /// Asks for a folder with sounds.
    pub(super) fn choose_folder(&mut self, cx: &mut Context<Self>) {
        self.choose(folder("Add"), cx, |this, paths, cx| this.import(paths, cx));
    }

    /// Asks for the folder of an exported board.
    pub(super) fn choose_bundle(&mut self, cx: &mut Context<Self>) {
        self.choose(folder("Import"), cx, |this, paths, cx| {
            if let Some(wrong) = paths.iter().find(|path| !is_bundle(path)) {
                let error = format!(
                    "{} is not an exported board. Choose a folder whose name ends in .soundboard.",
                    wrong.display()
                );
                this.notify.error("The board was not imported", error);
                return;
            }
            this.import(paths, cx);
        });
    }

    /// Asks where to put a copy of the open board, and writes it.
    pub fn export_board(&mut self, cx: &mut Context<Self>) {
        let Some(board) = self.board_id() else {
            return;
        };
        self.choose(folder("Export here"), cx, move |this, paths, cx| {
            let (Some(pad), Some(parent)) = (this.pad.clone(), paths.into_iter().next()) else {
                return;
            };
            let notify = this.notify.clone();
            let board = board.clone();
            let work = async move {
                match pad.export_board(&board, &parent) {
                    Ok(exported) if exported.skipped.is_empty() => {
                        notify.success("Board exported", exported.path.display().to_string());
                    }
                    Ok(exported) => {
                        let names: Vec<_> = exported.skipped.into_iter().map(|s| s.name).collect();
                        let body = format!(
                            "{} The files of these sounds are missing: {}.",
                            exported.path.display(),
                            names.join(", ")
                        );
                        notify.warning("Board exported without some sounds", body);
                    }
                    Err(error) => notify.error("The board was not exported", error),
                }
            };
            cx.background_executor().spawn(work).detach();
        });
    }

    fn choose(
        &mut self,
        options: PathPromptOptions,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Vec<PathBuf>, &mut Context<Self>) + 'static,
    ) {
        let answer = cx.prompt_for_paths(options);
        cx.spawn(async move |this, cx| {
            let result = answer.await;
            // Fails when the window was closed in the meantime.
            let _ = this.update(cx, |this, cx| match result {
                Ok(Ok(Some(paths))) => then(this, paths, cx),
                Ok(Err(error)) => {
                    let advice = format!("{error}. You can drop files onto this page instead.");
                    (this.notify).error("The file dialog could not be opened", advice);
                }
                // Cancelled.
                Ok(Ok(None)) | Err(_) => {}
            });
        })
        .detach();
    }

    /// The strip that follows an import, and lists what went wrong with it.
    pub(super) fn render_import(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let import = self.import.as_ref()?;
        let tokens = cx.tokens();
        let strip = div()
            .id("import")
            .test_support()
            .flex_none()
            .flex()
            .flex_col()
            .gap(u(8.0))
            .px(u(20.0))
            .py(u(12.0))
            .border_b_1()
            .border_color(tokens.separator);
        if let Some(current) = &import.current {
            let number = (import.done + 1).min(import.total.max(1));
            let title = match import.total {
                0 => "Looking for sounds\u{2026}".to_owned(),
                total => format!("Adding {number} of {total}"),
            };
            let share = 100.0 * import.done as f32 / import.total.max(1) as f32;
            return Some(
                strip
                    .role(Role::Status)
                    .aria_label(title.clone())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(u(12.0))
                            .child(div().flex_none().child(title))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(tokens.text_tertiary)
                                    .child(current.clone()),
                            )
                            .child(
                                Button::new("cancel-import")
                                    .ghost()
                                    .small()
                                    .named("Stop adding")
                                    .on_click(cx.listener(|this, _, _, cx| this.stop_import(cx))),
                            ),
                    )
                    .child(
                        Progress::new("import-progress")
                            .value(share)
                            .accessibility_label("Files added")
                            .h(u(4.0)),
                    )
                    .into_any_element(),
            );
        }
        let count = import.failures.len();
        let title = match count {
            1 => "1 item was not added".to_owned(),
            _ => format!("{count} items were not added"),
        };
        let more = count.saturating_sub(SHOWN_ERRORS);
        let rows = import.failures.iter().take(SHOWN_ERRORS).map(|failure| {
            div()
                .flex()
                .flex_wrap()
                .gap_x(u(8.0))
                .line_height(u(20.0))
                .child(div().child(failure.name.clone()))
                .child(
                    div()
                        .min_w_0()
                        .text_color(tokens.text_secondary)
                        .child(failure.reason.clone()),
                )
        });
        Some(
            strip
                .role(Role::Alert)
                .aria_label(title.clone())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(u(8.0))
                        .child(icon("circle-alert", 16.0, tokens.danger))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_weight(FontWeight::MEDIUM)
                                .child(title),
                        )
                        .child(
                            Button::new("dismiss-import")
                                .ghost()
                                .small()
                                .named("Dismiss")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.import = None;
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    div()
                        .id("import-errors")
                        .max_h(u(112.0))
                        .overflow_y_scroll()
                        .pl(u(24.0))
                        .flex()
                        .flex_col()
                        .gap(u(4.0))
                        .text_size(u(text::BODY))
                        .children(rows)
                        .children((more > 0).then(|| {
                            div()
                                .text_color(tokens.text_secondary)
                                .child(format!("And {more} more."))
                        })),
                )
                .into_any_element(),
        )
    }
}

fn folder(prompt: &'static str) -> PathPromptOptions {
    PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some(prompt.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn only_what_was_found_counts_as_progress() {
        let failure = || {
            News::Failed(Failure {
                name: "x".into(),
                reason: "y".into(),
            })
        };
        let mut import = Import {
            batches: 2,
            ..Import::default()
        };
        // Three folders without sounds, then four files, and a board with a sound left out.
        for news in [failure(), failure(), failure(), News::Found(5)] {
            import.on_news(&news);
        }
        assert_eq!((import.done, import.total), (0, 5));
        for news in [failure(), failure(), News::Finished] {
            import.on_news(&news);
        }
        assert_eq!((import.done, import.failures.len()), (1, 5));
        import.on_news(&News::Done);
        assert!(import.current.is_some(), "another batch follows");
        import.on_news(&News::Done);
        assert!(import.current.is_none());
        assert_eq!(import.failures.len(), 5);
    }

    #[test]
    fn folders_are_searched_by_name() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        std::fs::create_dir(root.join("more")).unwrap();
        for name in ["b.WAV", "a.mp3", "notes.txt", "more/c.ogg"] {
            std::fs::write(root.join(name), "").unwrap();
        }
        let mut found = Vec::new();
        sounds_in(root, MAX_DEPTH, &mut found).unwrap();
        let names: Vec<_> = found.iter().map(|path| name_of(path)).collect();
        assert_eq!(names, ["a.mp3", "b.WAV", "c.ogg"]);
        found.clear();
        sounds_in(root, 0, &mut found).unwrap();
        assert_eq!(found.len(), 2);
        assert!(!is_bundle(root));
    }
}
