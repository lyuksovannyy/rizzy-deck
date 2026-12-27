//! The recordings of the past: the list with their moving pictures, and the player of the one that is chosen.

use super::RecorderPage;
use super::library::{Session, Sessions, delete};
use super::moving::MovingPreviews;
use super::player::{PlayerRequest, RecordingPlayer, Soon, Standing, length_of};
use super::studio::{BAR, TIGHT_BELOW, is_stacked, keyed_item};
use super::text::{ago, bytes, clock, count, moment};
use super::versions::version_menu;
use super::widgets::{
    PANEL_INSET, Titled as _, Tone, hint, icon_button, line, note, person_picture, reveal,
};
use crate::builtin_keys;
use crate::shell::page_width;
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{EmptyState, ROW_INSET, SteadyTooltip as _, confirm, icon};
use deck_palette::open::Opener;
use deck_recorder::RecorderState;
use deck_recorder::takes::Version;
use deck_sunbird::{SunbirdSettings, avatar_url};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, SystemTime};

/// The list and what is open in it.
#[derive(Default)]
pub struct Recordings {
    pub(super) found: Option<Rc<Sessions>>,
    /// The recording whose contents are shown.
    pub(super) open: Option<PathBuf>,
    pub(super) player: Option<Entity<RecordingPlayer>>,
    /// Whether the files of what it plays were still written when it was opened.
    was_busy: bool,
    pub(super) previews: MovingPreviews,
    /// The keyboard of each row.
    pub(super) rows: HashMap<(PathBuf, Row), FocusHandle>,
    /// The chosen row has to come into view.
    pub(super) must_reveal: bool,
    is_scanning: bool,
    /// Something changed while the folders were read.
    is_stale: bool,
    /// The folders that are being deleted, which a look at the disk may still find.
    deleting: Vec<PathBuf>,
    pub(super) scroll: ScrollHandle,
}

/// A row that belongs to a recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Row {
    /// Its own.
    Recording,
    /// That of the original among its versions, where its own row is for closing it.
    Original,
    /// That of the version with this number.
    Version(u32),
}

/// What an edited recording has above and below its videos: the bar for saving, the timeline and the buttons. In
/// design pixels.
const AROUND_STAGE: f32 = 256.0;

/// How a recording is listed.
#[derive(Clone, Copy)]
enum Look {
    /// A row of the column at the left, with the player beside it.
    Row,
    /// Over the whole width, with the player below it once it is opened.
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
            let mut found = found.await;
            // Fails when the page is gone.
            let _ = this.update(cx, |this, cx| {
                let deleting = &this.recordings.deleting;
                (found.list).retain(|session| !deleting.contains(&session.folder));
                this.recordings.is_scanning = false;
                this.match_previews(&found, cx);
                let is_there = |folder: &PathBuf| found.list.iter().any(|s| s.folder == *folder);
                this.recordings
                    .rows
                    .retain(|(folder, _), _| is_there(folder));
                this.recordings.found = Some(Rc::new(found));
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

    pub(super) fn ask_to_delete(
        &mut self,
        session: &Session,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
        let versions = self.versions_of(session, cx);
        let size = session.bytes + versions.iter().map(|version| version.bytes).sum::<u64>();
        let mut text = format!(
            "The folder with all its files ({}) is deleted for good.",
            bytes(size)
        );
        match versions.len() {
            0 => {}
            1 => text.push_str(" This also deletes its other version."),
            n => {
                let _ = write!(text, " This also deletes its {n} other versions.");
            }
        }
        if self.services.exports.is_saving(&session.folder) {
            text.push_str(" What is being saved of it is given up.");
        }
        let (page, folder) = (cx.weak_entity(), session.folder.clone());
        confirm(
            title,
            text,
            "Delete recording",
            window,
            cx,
            move |window, cx| {
                let folder = folder.clone();
                // Fails when the window is closing.
                let _ = page.update(cx, |page, cx| page.delete_recording(folder, window, cx));
            },
        );
    }

    fn delete_recording(&mut self, folder: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.refuse_busy(&folder) {
            return;
        }
        // Nothing may have its files open, or they cannot be deleted on Windows.
        self.drop_preview(&folder);
        let is_it =
            |player: &mut Entity<RecordingPlayer>| player.read(cx).session().folder == folder;
        let player = self.recordings.player.take_if(is_it);
        let left = player.map(|player| player.update(cx, |player, _| player.give_up(window)));
        self.recordings.deleting.push(folder.clone());
        if let Some(found) = &self.recordings.found {
            // It would be opened again otherwise. If it is not deleted, the next look finds it.
            let mut others = Sessions::clone(found);
            others.list.retain(|session| session.folder != folder);
            self.recordings.found = Some(Rc::new(others));
        }
        cx.notify();
        let root = self.settings.output_folder();
        let (playback, notify) = (self.services.playback.clone(), self.services.notify.clone());
        let exports = self.services.exports.clone();
        let deleted = folder.clone();
        let done = cx.background_spawn(async move {
            if let Some(left) = left {
                left.close().await;
            }
            exports.give_up(&folder);
            playback.drop_view(&folder);
            playback.stop_preview(&folder);
            playback.close_files(&folder);
            delete(&folder, &root)?;
            if let Err(error) = playback.forget_preview(&folder) {
                notify.error(
                    "The small pictures of the recording were not deleted",
                    error,
                );
            }
            Ok::<_, std::io::Error>(())
        });
        cx.spawn(async move |this, cx| {
            let result = done.await;
            let _ = this.update(cx, |this, cx| {
                this.recordings.deleting.retain(|other| *other != deleted);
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

    /// The place in the list of the recording that is shown. Beside the list that is always one.
    pub(super) fn chosen(&self, is_wide: bool) -> Option<usize> {
        let found = self.recordings.found.as_ref()?;
        let open = self.recordings.open.as_ref();
        let at = open.and_then(|open| {
            let mut all = found.list.iter();
            all.position(|session| session.folder == *open)
        });
        at.or((is_wide && !found.list.is_empty()).then_some(0))
    }

    /// Opens the player of the recording that is shown, and closes that of another one. Away from the list
    /// nothing plays.
    pub(super) fn follow_player(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_seen = self.is_shown && self.view == super::View::Recordings;
        if is_seen {
            let is_wide = !is_stacked(window);
            // The first of the list was opened by itself. Once it is used it stays, also when a new recording
            // takes the first place.
            if is_wide
                && self.recordings.open.is_none()
                && let Some(player) = &self.recordings.player
                && player.read(cx).is_used()
            {
                let folder = player.read(cx).session().folder.clone();
                self.recordings.open = Some(folder);
            }
            let chosen = self.chosen(is_wide);
            let found = self.recordings.found.clone();
            let session = chosen.and_then(|at| found.as_ref()?.list.get(at));
            let is_busy = session.is_some_and(|session| is_written(&self.state, &session.folder));
            let now = self.recordings.player.as_ref();
            let is_same = match (now, session) {
                (Some(player), Some(session)) => {
                    player.read(cx).session().is_same(session)
                        && self.recordings.was_busy == is_busy
                }
                (now, session) => now.is_none() && session.is_none(),
            };
            if !is_same {
                self.recordings.was_busy = is_busy;
                if let Some(player) = self.recordings.player.take() {
                    // It leaves full screen and saves its changes.
                    player.update(cx, |player, cx| player.set_shown(false, window, cx));
                }
                self.recordings.player = session.map(|session| {
                    let services = self.services.clone();
                    let player = cx.new(|cx| RecordingPlayer::new(services, session.clone(), cx));
                    cx.subscribe(&player, |this, _, request, cx| match request {
                        PlayerRequest::Open(file) => this.open_file(Some(file.clone()), cx),
                        PlayerRequest::Changed => cx.notify(),
                    })
                    .detach();
                    player
                });
            }
        }
        let is_recording = self.is_recording();
        if let Some(player) = &self.recordings.player {
            player.update(cx, |player, cx| {
                player.set_shown(is_seen, window, cx);
                player.set_recording(is_recording, cx);
                if is_seen {
                    player.carry_out(window, cx);
                }
            });
        }
    }

    /// Tries again to show what needed ffmpeg.
    pub(super) fn retry_playing(&mut self, cx: &mut Context<Self>) {
        self.retry_previews(cx);
        if let Some(player) = &self.recordings.player {
            player.update(cx, RecordingPlayer::retry);
        }
    }

    /// The player of the recording that is shown.
    pub fn recording_player(&self) -> Option<&Entity<RecordingPlayer>> {
        self.recordings.player.as_ref()
    }

    pub(super) fn render_recordings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_wide = !is_stacked(window);
        let state = match &self.recordings.found {
            None => Some(EmptyState::new(
                "film",
                "Looking for recordings\u{2026}",
                "",
            )),
            Some(found) if found.list.is_empty() && found.problems.is_empty() => {
                let folder = self.settings.output_folder();
                let state = EmptyState::new(
                    "film",
                    "No recordings yet",
                    format!("What you record is kept in {}.", folder.display()),
                );
                Some(
                    state.action(
                        Button::new("go-to-studio")
                            .outline()
                            .title("Go to Studio")
                            .on_click(
                                cx.listener(|this, _, _, cx| this.show(super::View::Studio, cx)),
                            ),
                    ),
                )
            }
            Some(_) => None,
        };
        let [.., list] = self.sections.clone();
        let list = list.cached(StyleRefinement::default().size_full());
        if is_wide {
            let main = match state {
                Some(state) => state.into_any_element(),
                None => self.render_shown(cx),
            };
            return self.beside_list(list, main, cx);
        }
        match state {
            Some(state) => state.into_any_element(),
            // The player is in it.
            None => self.render_recording_list(window, cx),
        }
    }

    /// Folders that cannot be read.
    fn render_damaged(&self, cx: &App) -> Option<AnyElement> {
        let problems = &self.recordings.found.as_ref()?.problems;
        (!problems.is_empty()).then(|| {
            let title = format!("{} cannot be read.", count(problems.len(), "recording"));
            let fix = problems.join(" ");
            note("damaged", Tone::Problem, title, Some(fix.into()), None, cx)
        })
    }

    /// The list: the column at the left where there is room for something beside it, and all of the page
    /// elsewhere.
    pub(super) fn render_recording_list(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_wide = !is_stacked(window);
        let chosen = self.chosen(is_wide);
        let is_tight = page_width(window) < TIGHT_BELOW;
        let found = self.recordings.found.clone().unwrap_or_default();
        let now = SystemTime::now();
        let mut rows: Vec<AnyElement> = Vec::new();
        if !is_wide {
            rows.extend(self.render_damaged(cx));
        }
        for (index, session) in found.list.iter().enumerate() {
            let is_chosen = chosen == Some(index);
            let look = match is_wide {
                true => Look::Row,
                false => Look::Fold { is_tight },
            };
            // The open one stands out by itself.
            if index > 0 && !is_wide && !is_chosen {
                rows.push(div().px(u(ROW_INSET)).child(line(cx)).into_any_element());
            }
            rows.push(self.render_session(session, now, look, is_chosen, window, cx));
        }
        self.recordings.must_reveal = false;
        if rows.is_empty() {
            rows.push(hint("What you record is listed here.", cx));
        }
        let list = div()
            .flex_1()
            .min_h_0()
            .w_full()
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
                    .when(is_wide, |this| this.gap(u(2.0)))
                    .children(rows),
            )
            .vertical_scrollbar(&self.recordings.scroll);
        let title = match found.list.len() {
            0 => "Recordings".to_owned(),
            total => count(total, "recording"),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .when(is_wide, |this| {
                this.child(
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
            })
            .child(list)
            .into_any_element()
    }

    /// The recording that is chosen, beside the list.
    fn render_shown(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let damaged = self.render_damaged(cx);
        let chosen = self.chosen(true);
        let found = self.recordings.found.clone();
        let session = chosen.and_then(|at| found.as_ref()?.list.get(at));
        let details = session.map(|session| {
            let now = SystemTime::now();
            let mut title = session.title(now);
            let mut facts = self.facts(session, now);
            if let Some(version) = self.shown_version(session, cx) {
                let _ = write!(title, "  \u{b7}  {}", version.title());
                facts = vec![
                    length_of(version.duration_ms),
                    bytes(version.bytes),
                    format!("Saved {}", moment(version.created_unix_ms, now)),
                ];
            }
            let header = div()
                .flex_none()
                .w_full()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(u(8.0))
                .px(u(PANEL_INSET))
                .child(
                    div()
                        .flex_1()
                        .min_w(u(180.0))
                        .child(
                            div()
                                .truncate()
                                .text_size(u(text::TITLE))
                                .line_height(u(24.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(title.clone()),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(u(text::SMALL))
                                .line_height(u(16.0))
                                .text_color(cx.tokens().text_secondary)
                                .child(facts.join("  \u{b7}  ")),
                        ),
                )
                .children(self.render_actions(session, cx));
            let player = self.recordings.player.clone();
            if let Some(player) = &player {
                player.update(cx, |player, cx| {
                    player.set_standing(Standing::Beside, None, cx);
                });
            }
            div()
                .id("recording-details")
                .role(Role::Group)
                .aria_label(format!("Details of {title}"))
                .test_support()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .gap(u(8.0))
                .child(header)
                .children(self.render_people(session, cx))
                .children(player.map(|player| div().flex_1().min_h_0().child(player)))
                .children(render_owner(session, cx))
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(u(8.0))
            .px(u(4.0))
            .pt(u(12.0))
            .children(damaged.map(|damaged| div().flex_none().px(u(8.0)).child(damaged)))
            .children(details)
            .into_any_element()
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
        match session.versions.len() {
            0 => {}
            n => facts.push(count(n + 1, "version")),
        }
        if session.is_split() {
            facts.push(format!("Split, {}", count(manifest.tracks.len(), "file")));
        } else if !manifest.tracks.is_empty() {
            facts.push(count(manifest.tracks.len(), "track"));
        }
        facts
    }

    /// What sets a recording apart from most others.
    fn badge(&self, session: &Session) -> Option<&'static str> {
        if self.is_busy(&session.folder) {
            Some("Still being written")
        } else if !session.manifest.complete {
            Some("Not finished")
        } else if session.is_foreign {
            Some("Discord call")
        } else if session.is_replay() && session.place().is_some() {
            Some("Replay")
        } else {
            None
        }
    }

    fn render_session(
        &mut self,
        session: &Session,
        now: SystemTime,
        look: Look,
        is_open: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_row = matches!(look, Look::Row);
        let preview = self.render_preview(session, cx);
        let badge = self.badge(session);
        let saving = self.saving_words(&session.folder);
        let versions = self.versions_of(session, cx);
        // One of its versions is shown, and has a row of its own.
        let is_shown = is_open && (!is_row || self.shown_version(session, cx).is_none());
        let focus = self.row_focus(&session.folder, Row::Recording, cx);
        let tokens = cx.tokens().clone();
        let title = SharedString::from(session.title(now));
        let lines: Vec<String> = match look {
            Look::Row => {
                let (first, second) = session.title_lines(now);
                let length = clock(Duration::from_millis(session.manifest.duration_ms));
                let last = badge.map_or_else(|| bytes(session.bytes), ToOwned::to_owned);
                let mut last = format!("{length}  \u{b7}  {last}");
                if let Some(saving) = saving {
                    last = saving;
                } else if !versions.is_empty() && is_open {
                    // The others are listed below it.
                    last = format!("v1  \u{b7}  {last}");
                } else if !versions.is_empty() {
                    let versions = count(versions.len() + 1, "version");
                    // There is no room for the size as well.
                    let first = if badge.is_some() { &last } else { &length };
                    last = format!("{first}  \u{b7}  {versions}");
                }
                vec![first, second, last]
            }
            Look::Fold { is_tight } => {
                // Where there is no room for all, whole ones are left out.
                let mut facts = self.facts(session, now);
                // They are named when it is open.
                let people = session.manifest.participants.len();
                if people > 0 && !is_open {
                    facts.push(match people {
                        1 => "1 person".into(),
                        _ => format!("{people} people"),
                    });
                }
                if is_tight {
                    facts.truncate(2);
                }
                if let Some(saving) = saving {
                    facts = vec![saving];
                }
                vec![title.to_string(), facts.join("  \u{b7}  ")]
            }
        };
        let mut lines = lines.into_iter().map(SharedString::from);
        let first = lines.next().unwrap_or_default();
        let folder_name = SharedString::from(session.folder_name());
        let folder = session.folder.clone();
        let (menu_page, menu_session) = (cx.weak_entity(), session.clone());
        let on_key = session.clone();
        let must_reveal = self.recordings.must_reveal && is_shown;
        let header = div()
            .id("header")
            .role(Role::Button)
            .aria_label(title.clone())
            .map(|this| match is_row {
                true => this.aria_selected(is_shown),
                false => this.aria_expanded(is_open),
            })
            .test_support()
            .track_focus(&focus)
            .w_full()
            .flex()
            .items_center()
            .gap(u(10.0))
            .p(u(7.0))
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(tokens.accent.opacity(0.0))
            .focus_visible(|style| style.border_color(tokens.accent))
            .bg(if is_shown {
                tokens.selected
            } else {
                tokens.hovered.opacity(0.0)
            })
            .hover(|style| {
                style.bg(if is_shown {
                    tokens.selected_hover
                } else {
                    tokens.hovered
                })
            })
            .active(|style| {
                style.bg(if is_shown {
                    tokens.selected_pressed
                } else {
                    tokens.pressed
                })
            })
            .steady_tooltip(move |window, cx| Tooltip::new(folder_name.clone()).build(window, cx))
            .on_click(cx.listener(move |this, _, window, cx| {
                let closes = !is_row && this.recordings.open.as_ref() == Some(&folder);
                let open = (!closes).then(|| folder.clone());
                this.go_to(open, None, window, cx, |_, _, _| {});
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                let is = |key: &builtin_keys::BuiltinKey| key.pressed(&event.keystroke);
                // Where a row opens below itself, the other keys open it or move the list.
                let is_ours = is_row
                    || is(&builtin_keys::DELETE_RECORDING)
                    || is(&builtin_keys::DELETE_RECORDING_TOO)
                    || is(&builtin_keys::EDIT_CHOSEN);
                if is_ours && this.on_row_key((&on_key, None), event, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .child(preview)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .line_height(u(20.0))
                    .child(div().truncate().child(first))
                    .children(lines.enumerate().map(|(index, line)| {
                        div()
                            .id(("recording-facts", index))
                            .role(Role::Label)
                            .aria_label(line.clone())
                            .test_support()
                            .truncate()
                            .text_size(u(text::SMALL))
                            .line_height(u(16.0))
                            .text_color(tokens.text_secondary)
                            .child(line)
                    }))
                    // There is no room for it beside the title.
                    .children(badge.filter(|_| !is_row).map(|badge| {
                        div()
                            .truncate()
                            .text_size(u(text::SMALL))
                            .line_height(u(16.0))
                            .text_color(tokens.text_secondary)
                            .child(badge)
                    })),
            )
            .children((!is_row).then(|| {
                let sign = if is_open {
                    "chevron-down"
                } else {
                    "chevron-right"
                };
                icon(sign, 14.0, tokens.text_tertiary)
            }));
        let header = match must_reveal {
            true => reveal(header, &self.recordings.scroll).into_any_element(),
            false => header.into_any_element(),
        };
        let is_busy = self.is_busy(&session.folder);
        let can_copy = self.can_copy(&session.folder, None, cx);
        let row = div()
            .id(SharedString::from(format!(
                "recording-{}",
                session.folder.display()
            )))
            .test_support()
            .w_full()
            .flex_none()
            .child(header)
            .context_menu(move |menu, window, cx| {
                // Fails when the window is closing.
                let now = menu_page.update(cx, |page, cx| {
                    if is_row {
                        // Where a row opens below itself, it would move from under the menu.
                        page.select_for_menu(&menu_session.folder, None, window, cx);
                    }
                    page.player_of(&menu_session.folder, cx)
                        .map(|player| (player.is_playing(), player.has_failed()))
                });
                let (is_playing, has_failed) = now.ok().flatten().unwrap_or_default();
                let row = RowMenu {
                    is_playing,
                    has_failed,
                    plays_with_key: is_row,
                };
                actions_menu(
                    menu,
                    &menu_page,
                    &menu_session,
                    (is_busy, can_copy),
                    Some(row),
                )
            });
        match is_open && !is_row {
            // Its own menu ends with the row: what is below has others.
            true => div()
                .w_full()
                .flex_none()
                .child(row)
                .child(self.render_opened(session, window, cx))
                .into_any_element(),
            false => div()
                .w_full()
                .flex_none()
                .flex()
                .flex_col()
                .gap(u(2.0))
                .child(row)
                .children(match is_open {
                    true => self.render_versions(session, false, window, cx),
                    false => None,
                })
                .into_any_element(),
        }
    }

    /// The version that is played or edited, if this recording is open and it is not the original.
    fn shown_version(&self, session: &Session, cx: &App) -> Option<Version> {
        let number = self.player_of(&session.folder, cx)?.version()?;
        let versions = self.versions_of(session, cx);
        versions
            .into_iter()
            .find(|version| version.number == number)
    }

    /// The opened recording below its row.
    fn render_opened(
        &mut self,
        session: &Session,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let across = page_width(window) - 4.0 * PANEL_INSET;
        let most = (self.room.get() * 0.7).max(160.0);
        let height = (across * 9.0 / 16.0).clamp(120.0, most.max(120.0));
        let player = self.recordings.player.clone();
        let page = self.recordings.scroll.clone();
        let is_editing = (player.as_ref()).is_some_and(|player| player.read(cx).is_editing());
        let height = match is_editing {
            // The videos and the timeline are seen together, if the window is not too low for that.
            true => height.min((self.room.get() - AROUND_STAGE).max(120.0)),
            false => height,
        };
        if let Some(player) = &player {
            player.update(cx, |player, cx| {
                player.set_standing(Standing::Row(height), Some(&page), cx);
            });
        }
        div()
            .id("recording-details")
            .test_support()
            .w_full()
            .flex()
            .flex_col()
            .gap(u(8.0))
            .py(u(8.0))
            .children(self.render_people(session, cx))
            .children(self.render_versions(session, true, window, cx))
            .children(player)
            .child(
                div()
                    .flex()
                    .gap(u(8.0))
                    .px(u(PANEL_INSET))
                    .children(self.render_actions(session, cx)),
            )
            .children(render_owner(session, cx))
    }

    /// Who was there.
    fn render_people(&mut self, session: &Session, cx: &App) -> Option<AnyElement> {
        let people = &session.manifest.participants;
        if people.is_empty() {
            return None;
        }
        let shown = people.iter().map(|person| {
            let url = avatar_url(&person.user_id, person.avatar.as_deref());
            let picture = self.avatars.get(&url);
            div()
                .flex()
                .items_center()
                .gap(u(8.0))
                .child(person_picture(&person.name, picture, cx))
                .child(div().max_w(u(160.0)).truncate().child(person.name.clone()))
        });
        let row = div()
            .id("people")
            .flex_none()
            .flex()
            .flex_wrap()
            .gap_x(u(16.0))
            .gap_y(u(4.0))
            .px(u(PANEL_INSET))
            // Two rows of them; the stage needs the room more than they do.
            .max_h(u(44.0))
            .overflow_y_scroll()
            .children(shown);
        Some(row.into_any_element())
    }

    /// What can be done with what is shown: the recording, or a version of it.
    fn render_actions(&self, session: &Session, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let version = self.shown_version(session, cx);
        let player = self.player_of(&session.folder, cx);
        let is_editing = player.is_some_and(|player| player.is_editing());
        let why_not = player.map_or(Some("It is not open yet"), |player| player.why_not_edit());
        let number = version.as_ref().map(|version| version.number);
        let mut actions = Vec::new();
        if !is_editing {
            let title = match number {
                Some(_) => "Edit this version",
                None => "Edit",
            };
            let hint = builtin_keys::EDIT_RECORDING.hint(cx);
            let hint = hint.map_or_else(String::new, |keys| format!(" ({keys})"));
            let folder = session.folder.clone();
            let edit = Button::new("edit-recording")
                .outline()
                .small()
                .title(title)
                .disabled(why_not.is_some() || self.is_busy(&session.folder))
                .tooltip(match why_not {
                    Some(why_not) => why_not.to_owned(),
                    None => format!("Trim it, and save versions{hint}"),
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.edit_recording(&folder, number, window, cx);
                }));
            actions.push(edit.into_any_element());
        }
        let open = session.clone();
        let button = Button::new("open-recording").outline().small();
        let button = button.title(open_title(session));
        let button = button.on_click(cx.listener(move |this, _, _, cx| {
            let target = this.player_of(&open.folder, cx).and_then(|player| {
                player.version()?;
                player.target()
            });
            match target {
                Some(target) => this.open_file(Some(target), cx),
                None => this.open_whole(&open, cx),
            }
        }));
        actions.push(button.into_any_element());
        let (page, listed) = (cx.weak_entity(), session.clone());
        let is_busy = self.is_busy(&session.folder);
        let can_copy = self.can_copy(&session.folder, number, cx);
        let more = icon_button("recording-menu", "ellipsis", "More", cx).dropdown_menu_with_anchor(
            Anchor::TopRight,
            move |menu, _, cx| match (&version, page.upgrade()) {
                (Some(version), Some(page)) => {
                    version_menu(menu, &page, &listed, version, false, cx)
                }
                _ => actions_menu(menu, &page, &listed, (is_busy, can_copy), None),
            },
        );
        actions.push(more.into_any_element());
        actions
    }

    /// Whether a copy of a recording or a version can be made now: as the player says, if it has it.
    pub(super) fn can_copy(&self, folder: &Path, version: Option<u32>, cx: &App) -> bool {
        let player = self.player_of(folder, cx);
        let player = player.filter(|player| player.version() == version);
        !self.is_busy(folder)
            && !self.services.exports.is_saving(folder)
            && player.is_none_or(|player| player.why_not_copy().is_none())
    }

    /// The player, if it has this recording.
    pub(super) fn player_of<'a>(&self, folder: &Path, cx: &'a App) -> Option<&'a RecordingPlayer> {
        let player = self.recordings.player.as_ref()?.read(cx);
        (player.session().folder == folder).then_some(player)
    }

    /// Plays or pauses a recording or a version, and shows it if another one is shown.
    pub(super) fn play(
        &mut self,
        folder: &Path,
        version: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.go_to(
            Some(folder.to_owned()),
            version,
            window,
            cx,
            |this, _, cx| {
                if let Some(player) = &this.recordings.player {
                    player.update(cx, RecordingPlayer::toggle_play);
                }
                cx.notify();
            },
        );
    }

    /// Opens a recording with another program. None of the files of a split recording is the whole of it.
    fn open_whole(&self, session: &Session, cx: &mut Context<Self>) {
        let target = match session.is_split() {
            true => Some(session.folder.clone()),
            false => session.main_file(),
        };
        self.open_file(target, cx);
    }
}

pub(super) fn open_title(session: &Session) -> &'static str {
    if session.is_split() {
        "Open folder"
    } else {
        "Open"
    }
}

/// What only the menu of a row has: beside the button with the others there are buttons for it.
#[derive(Clone, Copy)]
struct RowMenu {
    is_playing: bool,
    /// It is open and cannot be played. The player says why.
    has_failed: bool,
    /// Whether the key for it works on the row, and does not open it.
    plays_with_key: bool,
}

/// The menu of a recording, for the button and for the row. `is_busy` while its files are written, and `can_copy` as
/// [`RecorderPage::can_copy`] says.
fn actions_menu(
    menu: PopupMenu,
    page: &WeakEntity<RecorderPage>,
    session: &Session,
    (is_busy, can_copy): (bool, bool),
    row: Option<RowMenu>,
) -> PopupMenu {
    type Run = fn(&mut RecorderPage, &Session, &mut Window, &mut Context<RecorderPage>);
    let item = |item: PopupMenuItem, run: Run| {
        let (page, session) = (page.clone(), session.clone());
        item.on_click(move |_, window, cx| {
            // Fails when the window is closing.
            let _ = page.update(cx, |page, cx| run(page, &session, window, cx));
        })
    };
    let menu = match row {
        Some(row) => {
            let title = if row.is_playing { "Pause" } else { "Play" };
            let play = match row.plays_with_key {
                true => keyed_item(title, builtin_keys::PLAY_CHOSEN.keys),
                false => PopupMenuItem::new(title),
            };
            let play = item(play, |page, session, window, cx| {
                page.play(&session.folder, None, window, cx);
            });
            let edit = keyed_item("Edit", builtin_keys::EDIT_CHOSEN.keys);
            let edit = item(edit, |page, session, window, cx| {
                page.edit_recording(&session.folder, None, window, cx);
            });
            menu.item(play.disabled(is_busy || row.has_failed))
                .item(item(
                    PopupMenuItem::new(open_title(session)),
                    |page, session, _, cx| page.open_whole(session, cx),
                ))
                .item(edit.disabled(is_busy || row.has_failed))
        }
        None => menu,
    };
    let copy = item(
        PopupMenuItem::new("Save as\u{2026}"),
        |page, session, window, cx| {
            page.ask_player(&session.folder, None, Soon::SaveAs, window, cx);
        },
    );
    menu.item(copy.disabled(!can_copy))
        .item(item(
            PopupMenuItem::new("Show in folder"),
            |page, session, _, cx| page.reveal(session, cx),
        ))
        .separator()
        .item(
            item(
                keyed_item(
                    "Delete recording\u{2026}",
                    builtin_keys::DELETE_RECORDING.keys,
                ),
                |page, session, window, cx| page.ask_to_delete(session, window, cx),
            )
            .danger()
            .disabled(session.is_foreign || is_busy),
        )
}

/// The menu of the original in the list of versions, where the recording has a row of its own above.
pub(super) fn original_menu(
    menu: PopupMenu,
    page: &Entity<RecorderPage>,
    session: &Session,
    cx: &App,
) -> PopupMenu {
    let this = page.read(cx);
    let player = this.player_of(&session.folder, cx);
    let player = player.filter(|player| player.version().is_none());
    let row = RowMenu {
        is_playing: player.is_some_and(RecordingPlayer::is_playing),
        has_failed: player.is_some_and(RecordingPlayer::has_failed),
        plays_with_key: true,
    };
    let is_busy = this.is_busy(&session.folder);
    let can_copy = this.can_copy(&session.folder, None, cx);
    let state = (is_busy, can_copy);
    actions_menu(menu, &page.downgrade(), session, state, Some(row))
}

/// Whose a recording is that is not our own.
fn render_owner(session: &Session, cx: &App) -> Option<AnyElement> {
    session.is_foreign.then(|| {
        div()
            .flex_none()
            .px(u(PANEL_INSET))
            .pb(u(8.0))
            .text_size(u(text::SMALL))
            .line_height(u(16.0))
            .text_color(cx.tokens().text_secondary)
            .child(
                "Made by the Discord call recorder. Delete it there. Your own arrangement, which \
                 videos and sounds are on and how loud, and what you edit are not kept for it. Use \
                 \u{201c}Save as\u{2026}\u{201d} for a copy.",
            )
            .into_any_element()
    })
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
