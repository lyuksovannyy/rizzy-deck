//! The recordings of the past, with what is in them.

use super::RecorderPage;
use super::library::{Session, Sessions, delete};
use super::studio::{BAR, TIGHT_BELOW, is_stacked, keyed_item};
use super::text::{ago, bytes, clock, count, track_kind};
use super::widgets::{PANEL_INSET, Titled as _, Tone, hint, line, note, person_picture};
use crate::shell::page_width;
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{EmptyState, ROW_INSET, SteadyTooltip as _, confirm, icon};
use deck_palette::open::Opener;
use deck_recorder::RecorderState;
use deck_sunbird::{SunbirdSettings, avatar_url};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// The list and what is open in it.
#[derive(Default)]
pub struct Recordings {
    found: Option<Sessions>,
    /// The recording whose contents are shown.
    open: Option<PathBuf>,
    is_scanning: bool,
    /// Something changed while the folders were read.
    is_stale: bool,
    scroll: ScrollHandle,
    /// Scrolls what is beside the list.
    details: ScrollHandle,
}

/// How a recording is listed.
#[derive(Clone, Copy)]
enum Look {
    /// A row of the column at the left, with the contents beside it.
    Row { is_shown: bool },
    /// Over the whole width, with the contents below it once it is opened.
    Fold { is_tight: bool },
}

impl RecorderPage {
    /// Reads the folders again, if the list is on the screen.
    pub(super) fn scan_recordings(&mut self, cx: &mut Context<Self>) {
        if !self.is_shown || self.view != super::View::Recordings {
            return;
        }
        if self.recordings.is_scanning {
            self.recordings.is_stale = true;
            return;
        }
        self.recordings.is_scanning = true;
        let output = self.settings.output_folder();
        let is_offered = self.services.media.discord().is_offered();
        let sunbird: Option<SunbirdSettings> = is_offered.then(|| self.services.settings.get());
        let found = cx.background_spawn(async move { Sessions::scan(&output, sunbird.as_ref()) });
        cx.spawn(async move |this, cx| {
            let found = found.await;
            // Fails when the page is gone.
            let _ = this.update(cx, |this, cx| {
                this.recordings.is_scanning = false;
                this.recordings.found = Some(found);
                if std::mem::take(&mut this.recordings.is_stale) {
                    this.scan_recordings(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The titles in the list, for tests.
    pub fn recording_titles(&self) -> Option<Vec<String>> {
        let found = self.recordings.found.as_ref()?;
        Some({
            let now = SystemTime::now();
            let titles = found.list.iter().map(|session| session.title(now));
            titles.collect()
        })
    }

    /// Opens something with the program of the system, which may take a moment to answer.
    pub(super) fn hand_over(
        &self,
        problem: &'static str,
        open: impl FnOnce(&dyn Opener) -> Result<(), String> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let (finder, notify) = (self.services.finder.clone(), self.services.notify.clone());
        cx.background_spawn(async move {
            if let Err(error) = open(finder.opener().as_ref()) {
                notify.error(problem, error);
            }
        })
        .detach();
    }

    fn open_file(&self, file: Option<PathBuf>, cx: &mut Context<Self>) {
        let Some(file) = file else {
            self.services.notify.error(
                "There is nothing to open",
                "The files of this recording were moved or deleted.",
            );
            return;
        };
        let open = move |opener: &dyn Opener| {
            let opened = opener.open_path(&file);
            opened.map_err(|error| error.to_string())
        };
        self.hand_over("The file could not be opened", open, cx);
    }

    fn reveal(&self, session: &Session, cx: &mut Context<Self>) {
        let target = session.main_file().unwrap_or(session.folder.clone());
        let reveal = move |opener: &dyn Opener| {
            let shown = opener.reveal_path(&target);
            shown.map_err(|error| error.to_string())
        };
        self.hand_over("The folder could not be opened", reveal, cx);
    }

    /// Whether the recorder still writes to this folder.
    fn is_busy(&self, folder: &Path) -> bool {
        // What the page has heard of may be a moment old.
        is_written(&self.state, folder)
            || (self.recorder.as_ref()).is_ok_and(|now| is_written(&now.state(), folder))
    }

    fn ask_to_delete(&mut self, session: &Session, window: &mut Window, cx: &mut Context<Self>) {
        if session.is_foreign {
            return;
        }
        if self.refuse_busy(&session.folder) {
            return;
        }
        let title = format!(
            "Delete \u{201c}{}\u{201d}?",
            session.title(SystemTime::now())
        );
        let text = format!(
            "The folder with all its files ({}) is deleted for good.",
            bytes(session.bytes)
        );
        let (page, folder) = (cx.weak_entity(), session.folder.clone());
        confirm(title, text, "Delete recording", window, cx, move |_, cx| {
            let folder = folder.clone();
            // Fails when the window is closing.
            let _ = page.update(cx, |page, cx| page.delete_recording(folder, cx));
        });
    }

    fn delete_recording(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        if self.refuse_busy(&folder) {
            return;
        }
        let root = self.settings.output_folder();
        let done = cx.background_spawn(async move { delete(&folder, &root) });
        cx.spawn(async move |this, cx| {
            let result = done.await;
            let _ = this.update(cx, |this, cx| {
                if let Err(error) = result {
                    let notify = &this.services.notify;
                    notify.error("The recording was not deleted", error);
                }
                this.scan_recordings(cx);
            });
        })
        .detach();
    }

    /// Says why a recording cannot be deleted while its files are written.
    fn refuse_busy(&self, folder: &Path) -> bool {
        let is_busy = self.is_busy(folder);
        if is_busy {
            self.services.notify.error(
                "The recording was not deleted",
                "Its files are still being written. Try again when it is finished.",
            );
        }
        is_busy
    }

    pub(super) fn render_recordings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_wide = !is_stacked(window);
        let Some(found) = self.recordings.found.clone() else {
            let state = EmptyState::new("film", "Looking for recordings\u{2026}", "");
            return self.beside_recordings(is_wide, Vec::new(), state.into_any_element(), cx);
        };
        let problems: Vec<AnyElement> = (!found.problems.is_empty())
            .then(|| {
                let title = format!(
                    "{} cannot be read.",
                    count(found.problems.len(), "recording")
                );
                let fix = found.problems.join(" ");
                div()
                    .pb(u(8.0))
                    .child(note(
                        "damaged",
                        Tone::Problem,
                        title,
                        Some(fix.into()),
                        None,
                        cx,
                    ))
                    .into_any_element()
            })
            .into_iter()
            .collect();
        if found.list.is_empty() && problems.is_empty() {
            let folder = self.settings.output_folder();
            let state = EmptyState::new(
                "film",
                "No recordings yet",
                format!("What you record is kept in {}.", folder.display()),
            )
            .action(
                Button::new("go-to-studio")
                    .outline()
                    .title("Go to Studio")
                    .on_click(cx.listener(|this, _, _, cx| this.show(super::View::Studio, cx))),
            )
            .into_any_element();
            return self.beside_recordings(is_wide, Vec::new(), state, cx);
        }
        if is_wide {
            return self.render_wide(&found, problems, cx);
        }
        let mut rows: Vec<AnyElement> = problems;
        let now = SystemTime::now();
        let is_tight = page_width(window) < TIGHT_BELOW;
        for (index, session) in found.list.iter().enumerate() {
            // The open one stands out by itself.
            let is_open = self.recordings.open.as_ref() == Some(&session.folder);
            if index > 0 && !is_open {
                rows.push(div().px(u(ROW_INSET)).child(line(cx)).into_any_element());
            }
            rows.push(self.render_session(session, now, Look::Fold { is_tight }, cx));
        }
        div()
            .size_full()
            .relative()
            .child(
                div()
                    .id("recordings")
                    .role(Role::List)
                    .aria_label("Recordings")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.recordings.scroll)
                    .px(u(PANEL_INSET))
                    .py(u(8.0))
                    .children(rows),
            )
            .vertical_scrollbar(&self.recordings.scroll)
            .into_any_element()
    }

    /// The list at the left, where the other views have theirs, and `main` beside it. Only `main` where
    /// there is no room for both.
    fn beside_recordings(
        &self,
        is_wide: bool,
        rows: Vec<AnyElement>,
        main: AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if !is_wide {
            return main;
        }
        let rows = if rows.is_empty() {
            vec![hint("What you record is listed here.", cx)]
        } else {
            rows
        };
        let total = self.recordings.found.as_ref().map(|found| found.list.len());
        let title = match total {
            Some(total) if total > 0 => count(total, "recording"),
            _ => "Recordings".to_owned(),
        };
        let list = div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .h(u(BAR - 1.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .px(u(PANEL_INSET + ROW_INSET))
                    .text_color(cx.tokens().text_secondary)
                    .child(title),
            )
            .child(line(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(
                        div()
                            .id("recordings")
                            .role(Role::List)
                            .aria_label("Recordings")
                            .test_support()
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.recordings.scroll)
                            .px(u(PANEL_INSET))
                            .py(u(8.0))
                            .flex()
                            .flex_col()
                            .gap(u(2.0))
                            .children(rows),
                    )
                    .vertical_scrollbar(&self.recordings.scroll),
            );
        self.beside_list(list, main, cx)
    }

    /// The list, and the recording that is chosen in it.
    fn render_wide(
        &mut self,
        found: &Sessions,
        problems: Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = cx.tokens().clone();
        let now = SystemTime::now();
        let mut list = found.list.iter();
        let shown = (list.clone())
            .find(|session| self.recordings.open.as_ref() == Some(&session.folder))
            .or_else(|| list.next());
        let rows = (found.list.iter())
            .map(|session| {
                let is_shown = shown.is_some_and(|shown| shown.folder == session.folder);
                self.render_session(session, now, Look::Row { is_shown }, cx)
            })
            .collect();
        let details = shown.map(|session| {
            let title = session.title(now);
            let facts = self.facts(session, now);
            div()
                .id("recording-details")
                .role(Role::Group)
                .aria_label(format!("Details of {title}"))
                .test_support()
                .flex()
                .flex_col()
                .child(
                    div()
                        .px(u(PANEL_INSET))
                        .child(
                            div()
                                .truncate()
                                .text_size(u(text::TITLE))
                                .line_height(u(24.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(title),
                        )
                        .child(
                            div()
                                .text_size(u(text::SMALL))
                                .line_height(u(16.0))
                                .text_color(tokens.text_secondary)
                                .child(facts.join("  \u{b7}  ")),
                        ),
                )
                .child(self.render_session_details(session, 0.0, cx))
        });
        let main = div()
            .size_full()
            .relative()
            .child(
                div()
                    .id("recording-main")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.recordings.details)
                    .p(u(12.0))
                    .children(problems)
                    .children(details),
            )
            .vertical_scrollbar(&self.recordings.details)
            .into_any_element();
        self.beside_recordings(true, rows, main, cx)
    }

    /// What is worth knowing about a recording at a glance, the most useful first.
    fn facts(&self, session: &Session, now: SystemTime) -> Vec<String> {
        let manifest = &session.manifest;
        let mut facts = Vec::new();
        if session.place().is_some() {
            facts.push(ago(manifest.created_unix_ms, &manifest.date, now));
        }
        facts.push(clock(Duration::from_millis(manifest.duration_ms)));
        facts.push(bytes(session.bytes));
        if session.is_split() {
            facts.push(format!("Split, {}", count(manifest.tracks.len(), "file")));
        } else if !manifest.tracks.is_empty() {
            facts.push(count(manifest.tracks.len(), "track"));
        }
        facts
    }

    fn render_session(
        &mut self,
        session: &Session,
        now: SystemTime,
        look: Look,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = cx.tokens();
        let manifest = &session.manifest;
        let is_row = matches!(look, Look::Row { .. });
        let is_open = match look {
            Look::Row { is_shown } => is_shown,
            Look::Fold { .. } => self.recordings.open.as_ref() == Some(&session.folder),
        };
        let title = SharedString::from(session.title(now));
        // Where there is no room for all, whole ones are left out.
        let mut facts = self.facts(session, now);
        // They are named when it is open.
        let people = manifest.participants.len();
        if people > 0 && !is_open && !is_row {
            facts.push(if people == 1 {
                "1 person".into()
            } else {
                format!("{people} people")
            });
        }
        if is_row || matches!(look, Look::Fold { is_tight: true }) {
            facts.truncate(3);
        }
        let folder_name = SharedString::from(session.folder_name());
        let badge = if self.is_busy(&session.folder) {
            Some("Still being written")
        } else if !manifest.complete {
            Some("Not finished")
        } else if session.is_foreign {
            Some("Discord call")
        } else if session.is_replay() && session.place().is_some() {
            Some("Replay")
        } else {
            None
        };
        // There is no room beside the title of a row.
        let badge = if let (true, Some(badge)) = (is_row, badge) {
            facts.truncate(1);
            facts.push(badge.to_owned());
            None
        } else {
            badge
        };
        let name = if session.is_foreign {
            icon("phone", 16.0, tokens.text_secondary)
        } else if session.is_replay() {
            icon("rotate-ccw", 16.0, tokens.text_secondary)
        } else if session.is_split() {
            icon("layers", 16.0, tokens.text_secondary)
        } else {
            icon("film", 16.0, tokens.text_secondary)
        };
        let folder = session.folder.clone();
        let (menu_page, menu_session) = (cx.weak_entity(), session.clone());
        let on_key = session.clone();
        let header = div()
            .id("header")
            .role(Role::Button)
            .aria_label(title.clone())
            .aria_expanded(is_open)
            .test_support()
            .tab_index(0)
            .w_full()
            .flex()
            .items_center()
            .gap(u(12.0))
            .px(u(ROW_INSET))
            .py(u(8.0))
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(tokens.accent.opacity(0.0))
            .focus_visible(|style| style.border_color(tokens.accent))
            .bg(if is_open {
                tokens.selected
            } else {
                tokens.hovered.opacity(0.0)
            })
            .hover(|style| {
                style.bg(if is_open {
                    tokens.selected_hover
                } else {
                    tokens.hovered
                })
            })
            .active(|style| {
                style.bg(if is_open {
                    tokens.selected_pressed
                } else {
                    tokens.pressed
                })
            })
            .steady_tooltip(move |window, cx| Tooltip::new(folder_name.clone()).build(window, cx))
            .on_click(cx.listener(move |this, _, _, cx| {
                let open = &mut this.recordings.open;
                let closes = !is_row && open.as_ref() == Some(&folder);
                *open = (!closes).then(|| folder.clone());
                cx.notify();
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                let is_plain = !event.keystroke.modifiers.modified();
                if is_plain && matches!(event.keystroke.key.as_str(), "delete" | "backspace") {
                    cx.stop_propagation();
                    this.ask_to_delete(&on_key, window, cx);
                }
            }))
            .child(name)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .line_height(u(20.0))
                    .child(div().truncate().child(title.clone()))
                    .child(
                        div()
                            .truncate()
                            .text_size(u(text::SMALL))
                            .line_height(u(16.0))
                            .text_color(tokens.text_secondary)
                            .child(facts.join("  \u{b7}  ")),
                    ),
            )
            .children(badge.map(|badge| {
                div()
                    .flex_none()
                    .text_size(u(text::SMALL))
                    .text_color(tokens.text_secondary)
                    .child(badge)
            }))
            .children((!is_row).then(|| {
                if is_open {
                    icon("chevron-down", 14.0, tokens.text_tertiary)
                } else {
                    icon("chevron-right", 14.0, tokens.text_tertiary)
                }
            }));
        div()
            .id(SharedString::from(format!(
                "recording-{}",
                session.folder.display()
            )))
            .test_support()
            .w_full()
            .child(header)
            .when(is_open && !is_row, |this| {
                // Lines up with the title.
                let inset = ROW_INSET + 16.0 + 12.0 - 8.0;
                this.child(self.render_session_details(session, inset, cx))
            })
            .context_menu(move |menu, _, _| {
                let item = |title: &'static str,
                            key: &'static str,
                            run: fn(
                    &mut RecorderPage,
                    &Session,
                    &mut Window,
                    &mut Context<RecorderPage>,
                )| {
                    let (page, session) = (menu_page.clone(), menu_session.clone());
                    let item = if key.is_empty() {
                        PopupMenuItem::new(title)
                    } else {
                        keyed_item(title, key)
                    };
                    item.on_click(move |_, window, cx| {
                        // Fails when the window is closing.
                        let _ = page.update(cx, |page, cx| run(page, &session, window, cx));
                    })
                };
                let open = match menu_session.is_split() {
                    true => item("Open folder", "", |page, session, _, cx| {
                        page.open_file(Some(session.folder.clone()), cx);
                    }),
                    false => item("Open", "", |page, session, _, cx| {
                        page.open_file(session.main_file(), cx);
                    }),
                };
                menu.item(open)
                    .item(item("Show in folder", "", |page, session, _, cx| {
                        page.reveal(session, cx);
                    }))
                    .separator()
                    .item(
                        item("Delete\u{2026}", "Delete", |page, session, window, cx| {
                            page.ask_to_delete(session, window, cx);
                        })
                        .danger()
                        .disabled(menu_session.is_foreign),
                    )
            })
            .into_any_element()
    }

    /// Who was there, the files, and what can be done with them.
    fn render_session_details(
        &mut self,
        session: &Session,
        inset: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let is_busy = self.is_busy(&session.folder);
        let (open, reveal, remove) = (session.clone(), session.clone(), session.clone());
        let people: Vec<AnyElement> = session
            .manifest
            .participants
            .iter()
            .map(|person| {
                let url = avatar_url(&person.user_id, person.avatar.as_deref());
                let picture = self.avatars.get(&url);
                div()
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .child(person_picture(&person.name, picture, cx))
                    .child(div().max_w(u(160.0)).truncate().child(person.name.clone()))
                    .into_any_element()
            })
            .collect();
        let length = clock(Duration::from_millis(session.manifest.duration_ms));
        // More than one if an encoder had to be replaced.
        let program = session.manifest.program.iter().flat_map(|program| {
            let files = std::iter::once(&program.file).chain(&program.more_files);
            files.enumerate().map(|(index, file)| {
                let size = bytes(session.size(file).unwrap_or_default());
                let shape = format!("{} \u{d7} {}", program.width, program.height);
                let (title, about) = match index {
                    0 if program.more_files.is_empty() => (
                        "Whole scene".to_owned(),
                        format!("{shape}, {length}, {size}"),
                    ),
                    n => (
                        format!("Whole scene, part {}", n + 1),
                        format!("{shape}, {size}"),
                    ),
                };
                ("clapperboard", title, about, file.clone())
            })
        });
        let is_program = |file: &String| {
            let mut programs = session.manifest.program.iter();
            programs.any(|program| program.file == *file || program.more_files.contains(file))
        };
        // The program is a track, too, for programs that know nothing else.
        let tracks = session.manifest.tracks.iter();
        let tracks = tracks
            .filter(|track| !is_program(&track.file))
            .map(|track| {
                let (icon, kind) = track_kind(track.kind);
                let length = clock(Duration::from_millis(track.duration_ms));
                (
                    icon,
                    track.label.clone(),
                    format!("{kind}, {length}, {}", bytes(track.bytes)),
                    track.file.clone(),
                )
            });
        let files: Vec<AnyElement> = program
            .chain(tracks)
            .enumerate()
            .map(|(index, (name, label, about, file))| {
                let path = session.file(&file);
                let is_there = path.is_some();
                let color = tokens.text_secondary;
                div()
                    .id(("file", index))
                    .role(Role::Button)
                    .aria_label(format!("Open {label}, {about}"))
                    .aria_disabled(!is_there)
                    .test_support()
                    .h(u(28.0))
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .px(u(8.0))
                    .rounded(px(radius::SMALL))
                    .border_1()
                    .border_color(tokens.accent.opacity(0.0))
                    .when(!is_there, |this| this.opacity(crate::ui::DISABLED))
                    .when(is_there, |this| {
                        this.tab_index(0)
                            .focus_visible(|style| style.border_color(tokens.accent))
                            .hover(|style| style.bg(tokens.hovered))
                            .active(|style| style.bg(tokens.pressed))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_file(path.clone(), cx);
                            }))
                    })
                    .child(icon(name, 14.0, color))
                    .child(div().flex_1().min_w_0().truncate().child(label))
                    .child(
                        div()
                            .flex_none()
                            .text_size(u(text::SMALL))
                            .text_color(tokens.text_secondary)
                            .child(if is_there {
                                about
                            } else {
                                "File is missing".to_owned()
                            }),
                    )
                    .into_any_element()
            })
            .collect();
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(u(8.0))
            .pl(u(inset))
            .pr(u(ROW_INSET))
            .pt(u(8.0))
            .pb(u(12.0))
            .when(!people.is_empty(), |this| {
                this.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_x(u(16.0))
                        .gap_y(u(4.0))
                        .px(u(8.0))
                        .children(people),
                )
            })
            .child(div().flex().flex_col().children(files))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(u(8.0))
                    .px(u(8.0))
                    .child(
                        Button::new("open-recording")
                            .outline()
                            .small()
                            // None of the files of a split recording is the whole of it.
                            .title(if session.is_split() {
                                "Open folder"
                            } else {
                                "Open"
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let target = match open.is_split() {
                                    true => Some(open.folder.clone()),
                                    false => open.main_file(),
                                };
                                this.open_file(target, cx);
                            })),
                    )
                    .when(!session.is_split(), |this| {
                        this.child(
                            Button::new("reveal-recording")
                                .outline()
                                .small()
                                .title("Show in folder")
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.reveal(&reveal, cx)),
                                ),
                        )
                    })
                    .when(!session.is_foreign, |this| {
                        this.child(
                            Button::new("delete-recording")
                                .outline()
                                .small()
                                .title("Delete\u{2026}")
                                .disabled(is_busy)
                                .when(is_busy, |this| this.tooltip("Its files are still written"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.ask_to_delete(&remove, window, cx);
                                })),
                        )
                    }),
            )
            .when(session.is_foreign, |this| {
                this.child(
                    div()
                        .px(u(8.0))
                        .text_size(u(text::SMALL))
                        .text_color(tokens.text_secondary)
                        .child("Made by the Discord call recorder. Delete it there."),
                )
            })
    }
}

/// Whether files are written into this folder: it is recorded now, or its end is being saved.
fn is_written(state: &RecorderState, folder: &Path) -> bool {
    let mut finishing = state.finishing_folders.iter();
    state.folder.as_deref() == Some(folder) || finishing.any(|other| other == folder)
}

#[cfg(test)]
mod tests {
    use super::{Path, RecorderState, is_written};

    #[test]
    fn a_recording_is_busy_until_its_end_is_saved() {
        let folder = Path::new("/recordings/now");
        let mut state = RecorderState::default();
        assert!(!is_written(&state, folder));
        state.folder = Some(folder.into());
        assert!(is_written(&state, folder));
        // Stopped, and the next one runs already.
        state.folder = Some("/recordings/next".into());
        state.finishing_folders = vec!["/recordings/other".into(), folder.into()];
        assert!(is_written(&state, folder));
        state.finishing_folders.pop();
        assert!(!is_written(&state, folder));
    }
}
