//! The recordings of the past, with what is in them.

use super::RecorderPage;
use super::library::{Session, Sessions, delete};
use super::sources::person_picture;
use super::text::{ago, bytes, clock, count, track_kind};
use super::widgets::{Titled as _, line, problem};
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{EmptyState, ROW_INSET, icon};
use deck_sunbird::{SunbirdSettings, avatar_url};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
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
        let sunbird: SunbirdSettings = self.services.settings.get();
        let found = cx.background_spawn(async move { Sessions::scan(&output, &sunbird) });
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
        Some(found.list.iter().map(Session::title).collect())
    }

    fn open_file(&self, file: Option<&Path>) {
        let notify = &self.services.notify;
        let Some(file) = file else {
            notify.error(
                "There is nothing to open",
                "The files of this recording were moved or deleted.",
            );
            return;
        };
        if let Err(error) = self.services.finder.opener().open_path(file) {
            notify.error("The file could not be opened", error);
        }
    }

    fn reveal(&self, session: &Session) {
        let target = session.main_file().unwrap_or(session.folder.clone());
        if let Err(error) = self.services.finder.opener().reveal_path(&target) {
            let notify = &self.services.notify;
            notify.error("The folder could not be opened", error);
        }
    }

    fn ask_to_delete(&mut self, session: &Session, window: &mut Window, cx: &mut Context<Self>) {
        if session.is_foreign {
            return;
        }
        let title = format!("Delete \u{201c}{}\u{201d}?", session.title());
        let text = format!(
            "The folder with all its files ({}) is deleted for good.",
            bytes(session.bytes)
        );
        let (page, folder) = (cx.weak_entity(), session.folder.clone());
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (page, folder) = (page.clone(), folder.clone());
            alert
                .title(title.clone())
                .description(text.clone())
                .confirm()
                .ok_text("Delete recording")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    // Fails when the window is closing.
                    let _ = page.update(cx, |page, cx| page.delete_recording(folder.clone(), cx));
                    true
                })
        });
    }

    fn delete_recording(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        if self.state.folder.as_ref() == Some(&folder) {
            let notify = &self.services.notify;
            notify.error("The recording was not deleted", "It is still being made.");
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

    pub(super) fn render_recordings(
        &mut self,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(found) = self.recordings.found.clone() else {
            return EmptyState::new("film", "Looking for recordings\u{2026}", "")
                .into_any_element();
        };
        let problems: Vec<AnyElement> = (!found.problems.is_empty())
            .then(|| {
                let title = format!(
                    "{} cannot be read.",
                    count(found.problems.len(), "recording")
                );
                let fix = found.problems.join(" ");
                div()
                    .px(u(8.0))
                    .pb(u(8.0))
                    .child(problem("damaged", title, Some(fix.into()), None, cx))
                    .into_any_element()
            })
            .into_iter()
            .collect();
        if found.list.is_empty() && problems.is_empty() {
            let folder = self.settings.output_folder();
            return EmptyState::new(
                "film",
                "No recordings yet",
                format!("What you record is kept in {}.", folder.display()),
            )
            .action(
                Button::new("record-first")
                    .primary()
                    .title("Start recording")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show(super::View::Studio, cx);
                        this.toggle_recording(cx);
                    })),
            )
            .into_any_element();
        }
        let mut rows: Vec<AnyElement> = problems;
        let now = SystemTime::now();
        for (index, session) in found.list.iter().enumerate() {
            // The open one stands out by itself.
            let is_open = self.recordings.open.as_ref() == Some(&session.folder);
            if index > 0 && !is_open {
                rows.push(div().px(u(ROW_INSET)).child(line(cx)).into_any_element());
            }
            rows.push(self.render_session(session, now, cx));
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
                    .px(u(8.0))
                    .py(u(8.0))
                    .children(rows),
            )
            .vertical_scrollbar(&self.recordings.scroll)
            .into_any_element()
    }

    fn render_session(
        &mut self,
        session: &Session,
        now: SystemTime,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = cx.tokens();
        let manifest = &session.manifest;
        let is_open = self.recordings.open.as_ref() == Some(&session.folder);
        let title = SharedString::from(session.title());
        let mut facts = vec![
            ago(manifest.created_unix_ms, &manifest.date, now),
            clock(Duration::from_millis(manifest.duration_ms)),
            bytes(session.bytes),
        ];
        if !manifest.tracks.is_empty() {
            facts.push(count(manifest.tracks.len(), "track"));
        }
        if !manifest.participants.is_empty() {
            let people = manifest.participants.len();
            facts.push(if people == 1 {
                "1 person".into()
            } else {
                format!("{people} people")
            });
        }
        let badge = if !manifest.complete {
            Some("Not finished")
        } else if session.is_foreign {
            Some("Discord call")
        } else if session.is_replay() {
            Some("Replay")
        } else {
            None
        };
        let name = if session.is_foreign {
            icon("phone", 16.0, tokens.text_secondary)
        } else if session.is_replay() {
            icon("rotate-ccw", 16.0, tokens.text_secondary)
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
            .on_click(cx.listener(move |this, _, _, cx| {
                let open = &mut this.recordings.open;
                *open = (open.as_ref() != Some(&folder)).then(|| folder.clone());
                cx.notify();
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "delete" | "backspace") {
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
                    .text_color(tokens.text_tertiary)
                    .child(badge)
            }))
            .child(if is_open {
                icon("chevron-down", 14.0, tokens.text_tertiary)
            } else {
                icon("chevron-right", 14.0, tokens.text_tertiary)
            });
        div()
            .id(SharedString::from(format!(
                "recording-{}",
                session.folder.display()
            )))
            .test_support()
            .w_full()
            .child(header)
            .when(is_open, |this| {
                this.child(self.render_session_details(session, cx))
            })
            .context_menu(move |menu, _, _| {
                let item = |title: &'static str,
                            run: fn(
                    &mut RecorderPage,
                    &Session,
                    &mut Window,
                    &mut Context<RecorderPage>,
                )| {
                    let (page, session) = (menu_page.clone(), menu_session.clone());
                    PopupMenuItem::new(title).on_click(move |_, window, cx| {
                        // Fails when the window is closing.
                        let _ = page.update(cx, |page, cx| run(page, &session, window, cx));
                    })
                };
                menu.item(item("Open", |page, session, _, _| {
                    page.open_file(session.main_file().as_deref());
                }))
                .item(item("Show in folder", |page, session, _, _| {
                    page.reveal(session);
                }))
                .separator()
                .item(
                    item("Delete\u{2026}", |page, session, window, cx| {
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
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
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
                    .child(person_picture(&person.name, picture))
                    .child(div().max_w(u(160.0)).truncate().child(person.name.clone()))
                    .into_any_element()
            })
            .collect();
        let program = session.manifest.program.iter().map(|program| {
            let about = format!("{} \u{d7} {}", program.width, program.height);
            (
                "clapperboard",
                "Program".to_owned(),
                about,
                program.file.clone(),
            )
        });
        let tracks = session.manifest.tracks.iter().map(|track| {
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
                            .on_click(cx.listener(move |this, _, _, _| {
                                this.open_file(path.as_deref());
                            }))
                    })
                    .child(icon(name, 14.0, tokens.text_tertiary))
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
            // Lines up with the title.
            .pl(u(ROW_INSET + 16.0 + 12.0 - 8.0))
            .pr(u(ROW_INSET))
            .pt(u(4.0))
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
                            .title("Open")
                            .on_click(cx.listener(move |this, _, _, _| {
                                this.open_file(open.main_file().as_deref());
                            })),
                    )
                    .child(
                        Button::new("reveal-recording")
                            .outline()
                            .small()
                            .title("Show in folder")
                            .on_click(cx.listener(move |this, _, _, _| this.reveal(&reveal))),
                    )
                    .when(!session.is_foreign, |this| {
                        this.child(
                            Button::new("delete-recording")
                                .outline()
                                .small()
                                .title("Delete\u{2026}")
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
                        .text_color(tokens.text_tertiary)
                        .child("Made by the Discord call recorder. Delete it there."),
                )
            })
    }
}
