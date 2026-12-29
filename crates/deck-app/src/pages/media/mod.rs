//! What was recorded: the list with moving pictures, and the player that also edits. Another view of the page has the
//! files that were opened in the [viewer](crate::viewer), which opens them in windows of their own.
//!
//! The page starts no recording by a button, but one that runs can be marked, paused and stopped here, the instant
//! replay can be saved, and the keys for the recording work as on the page [Recorder](super::recorder). Both share how that looks, in
//! [`controls`](super::recorder::controls).

mod files;
mod library;
mod moving;
pub mod player;
mod recordings;
pub mod timeline;
mod versions;

pub use self::files::FilesView;
pub use self::player::keys::{Press, key_of, title_of};
pub(crate) use self::player::precise;
pub(crate) use self::player::press_for_file;
pub use self::player::{Around, PlayerRequest, RecordingPlayer};
use self::recordings::Recordings;
use super::Page;
use super::recorder::avatars::Avatars;
use super::recorder::controls::{self, Shortcuts};
use super::recorder::ffmpeg::{FfmpegFound, FfmpegNote, problem_notes, problem_with_ffmpeg};
use super::recorder::frame::{self, Section};
use super::recorder::studio::{TIGHT_BELOW, is_stacked};
use super::recorder::{SetMark, TogglePause, ToggleRecording};
use crate::services::{Diagnostic, ExportState, Request, ServiceError, ServiceId, Services};
use crate::shell::page_width;
use crate::theme::{ActiveTokens as _, text as size, u};
use crate::ui::{ActionTooltip as _, PageScaffold, Segmented, Unsaved, Weight, page_action};
use crate::{bridge, builtin_keys};
use deck_recorder::takes::inside;
use deck_recorder::{Phase, RecorderEvent, RecorderHandle, RecorderSettings, RecorderState};
use gpui_kit::component::WindowExt as _;
use gpui_kit::*;
use std::cell::Cell;
use std::rc::Rc;

const CONTEXT: &str = "Media";

actions!(
    media_page,
    [
        /// Lets the user choose a file for the viewer.
        OpenFile
    ]
);

/// The views of the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    /// What was recorded.
    Recordings,
    /// What was opened in the viewer.
    Files,
}

impl View {
    const ALL: [Self; 2] = [Self::Recordings, Self::Files];

    const fn title(self) -> &'static str {
        match self {
            Self::Recordings => "Recordings",
            Self::Files => "Recent files",
        }
    }

    /// The part of the page that this view is, for [`Page::go_to`].
    pub const fn part(self) -> &'static str {
        match self {
            Self::Recordings => "recordings",
            Self::Files => "files",
        }
    }
}

/// The start of the parts that are recordings, for [`Page::go_to`].
pub(crate) const TAKE_PART: &str = "take/";

/// The page's view.
pub struct MediaPage {
    services: Services,
    /// Why the recorder does not run, or its handle.
    recorder: Result<RecorderHandle, ServiceError>,
    /// What the recorder said last. It says which files are still written.
    state: RecorderState,
    settings: RecorderSettings,
    /// Nothing can be played for want of it.
    lacks_ffmpeg: bool,
    /// What does not work, of any service.
    problems: Vec<Diagnostic>,
    ffmpeg: Entity<FfmpegNote>,
    shortcuts: Shortcuts,
    avatars: Avatars,
    view: View,
    recordings: Recordings,
    files: Entity<FilesView>,
    is_shown: bool,
    focus: FocusHandle,
    /// Gets the keyboard as soon as the page is drawn.
    next_focus: Option<FocusHandle>,
    /// What on the page had the keyboard last. It gets it back from a dialog that closes.
    last_focus: Option<FocusHandle>,
    /// The height below the header in design pixels, as it was drawn last.
    room: Rc<Cell<f32>>,
    /// The list, which is not drawn again for every picture of the player.
    list: Entity<Section<Self>>,
    /// Follows the recorder's events. Replaced when it starts again.
    _events: Option<Task<()>>,
}

impl Page for MediaPage {
    const ID: &'static str = "media";
    const TITLE: &'static str = "Media";
    const ICON: &'static str = "clapperboard";

    fn install(cx: &mut App) {
        cx.bind_keys([
            builtin_keys::TOGGLE_RECORDING_IN_MEDIA.bind(ToggleRecording, Some(CONTEXT), cx),
            builtin_keys::TOGGLE_PAUSE_IN_MEDIA.bind(TogglePause, Some(CONTEXT), cx),
            builtin_keys::SET_MARK_IN_MEDIA.bind(SetMark, Some(CONTEXT), cx),
            builtin_keys::OPEN_FILE_IN_MEDIA.bind(OpenFile, Some(CONTEXT), cx),
            builtin_keys::UNDO_EDIT.bind(player::UndoEdit, Some(player::EDITOR), cx),
            builtin_keys::DUPLICATE_TEXT.bind(player::DuplicateText, Some(player::EDITOR), cx),
        ]);
    }

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let services = Services::global(cx).clone();
        // What has the keyboard may go away by itself, as the row of a recording that is gone.
        cx.on_focus_lost(window, |_, window, cx| {
            let lost = window.focused(cx);
            // Whoever gets it as planned gets it before this.
            cx.defer_in(window, move |this, window, cx| {
                if this.is_shown && this.next_focus.is_none() && window.focused(cx) == lost {
                    let last = this.last_focus.take();
                    let last = last.filter(|focus| focus.is_rendered(window));
                    let focus = last.unwrap_or_else(|| this.focus.clone());
                    focus.focus(window, cx);
                }
            });
        })
        .detach();
        bridge::deliver(services.changes(), cx, |this: &mut Self, changed, cx| {
            if changed.contains(&ServiceId::Recorder) {
                this.connect(cx);
            }
        })
        .detach();
        bridge::deliver(
            services.settings.subscribe(),
            cx,
            |this: &mut Self, _, cx| this.follow_settings(cx),
        )
        .detach();
        bridge::deliver(
            services.diagnostics.subscribe(),
            cx,
            |this: &mut Self, _, cx| this.follow_problems(cx),
        )
        .detach();
        bridge::deliver(
            services.shortcuts.subscribe(),
            cx,
            |this: &mut Self, _, cx| {
                this.shortcuts = Shortcuts::read(&this.services);
                cx.notify();
            },
        )
        .detach();
        bridge::deliver(
            services.exports.events(),
            cx,
            |this: &mut Self, exports, cx| {
                for export in exports {
                    if matches!(export.state, ExportState::Saved(_) | ExportState::Cancelled) {
                        // The service has told the user.
                        this.services.exports.dismiss(export.id);
                    }
                    if export.state.is_over() {
                        this.scan_recordings(cx);
                    }
                }
                cx.notify();
            },
        )
        .detach();
        let (avatars, arrivals) = Avatars::new(!cfg!(any(test, feature = "test-support")));
        bridge::deliver(arrivals, cx, |this: &mut Self, loaded, cx| {
            for picture in loaded {
                this.avatars.add(picture);
            }
            cx.notify();
        })
        .detach();
        let ffmpeg = cx.new(|_| FfmpegNote::new(services.clone()));
        cx.subscribe(&ffmpeg, |this, _, _: &FfmpegFound, cx| {
            this.follow_problems(cx);
        })
        .detach();

        let page = cx.entity();
        let mut this = Self {
            recorder: services.recorder.handle(),
            state: RecorderState::default(),
            settings: services.settings.get(),
            lacks_ffmpeg: problem_with_ffmpeg(&services).is_some(),
            problems: services.diagnostics.list(),
            ffmpeg,
            shortcuts: Shortcuts::read(&services),
            avatars,
            view: View::Recordings,
            recordings: Recordings::default(),
            files: cx.new(|cx| FilesView::new(window, cx)),
            is_shown: false,
            focus: cx.focus_handle(),
            next_focus: None,
            last_focus: None,
            room: Rc::default(),
            list: cx.new(|cx| Section::new(&page, Self::render_recording_list, cx)),
            _events: None,
            services,
        };
        this.connect(cx);
        this
    }

    fn shown(&mut self, visible: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.is_shown = visible;
        if !visible {
            self.next_focus = None;
            // Of a recording that was started here. Nobody would know what the next question is about.
            self.services.media.take_back_all();
        }
        self.follow_view(window, cx);
    }

    /// Its parts are `recordings` and `files`, and "take/<name of the folder>" for a recording.
    fn go_to(&mut self, part: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(name) = part.strip_prefix(TAKE_PART) {
            self.show(View::Recordings, window, cx);
            if let Some(folder) = inside(&self.settings.output_folder(), name) {
                // The list may still be read. It opens the recording as soon as that is there.
                self.go_to(Some(folder), None, window, cx, |_, _, _| {});
            }
            return;
        }
        match View::ALL.into_iter().find(|view| view.part() == part) {
            Some(view) => self.show(view, window, cx),
            None => log::debug!("the page Media has no part {part:?}"),
        }
    }

    fn initial_focus(&self) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }

    fn unsaved(&self, cx: &mut Context<Self>) -> Option<Unsaved> {
        let player = self.recordings.player.clone()?;
        player.update(cx, |player, cx| player.unsaved(cx))
    }
}

impl MediaPage {
    /// The view that is shown.
    pub fn view(&self) -> View {
        self.view
    }

    /// The files that were opened.
    pub fn files(&self) -> &Entity<FilesView> {
        &self.files
    }

    /// Shows another view.
    pub fn show(&mut self, view: View, window: &mut Window, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.view, view) != view {
            self.follow_view(window, cx);
        }
    }

    /// Whether the recordings are on the screen.
    fn shows_recordings(&self) -> bool {
        self.is_shown && self.view == View::Recordings
    }

    /// Starts and stops what costs something, depending on what is on the screen.
    fn follow_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shows_files = self.is_shown && self.view == View::Files;
        (self.files).update(cx, |files, cx| files.set_shown(shows_files, cx));
        self.follow_previews(cx);
        self.scan_recordings(cx);
        self.follow_player(window, cx);
        cx.notify();
    }

    fn views(&self, cx: &Context<Self>) -> Segmented {
        let this = cx.weak_entity();
        Segmented::new(
            "media-view",
            "View of the page Media",
            View::ALL.iter().map(|view| view.title().into()).collect(),
            View::ALL.iter().position(|view| *view == self.view),
        )
        .on_change(move |index, window, cx| {
            // Fails only while the window is being closed.
            let _ = this.update(cx, |this, cx| this.show(View::ALL[index], window, cx));
        })
    }

    /// Takes over the recorder, which may start after the page was opened, or anew.
    fn connect(&mut self, cx: &mut Context<Self>) {
        self.recorder = self.services.recorder.handle();
        self._events = None;
        // Without a recorder nothing is written any more.
        self.state = RecorderState::default();
        if let Ok(recorder) = &self.recorder {
            self._events = Some(bridge::deliver(
                recorder.subscribe(),
                cx,
                |this: &mut Self, events, cx| {
                    for event in events {
                        this.on_recorder(event, cx);
                    }
                    cx.notify();
                },
            ));
            self.state = recorder.state();
        }
        self.scan_recordings(cx);
        cx.notify();
    }

    fn on_recorder(&mut self, event: RecorderEvent, cx: &mut Context<Self>) {
        match event {
            RecorderEvent::State(state) => self.state = *state,
            RecorderEvent::Finished { .. } | RecorderEvent::ReplaySaved { .. } => {
                self.scan_recordings(cx);
            }
            _ => {}
        }
    }

    /// Tries again what needed ffmpeg once it is there.
    fn follow_problems(&mut self, cx: &mut Context<Self>) {
        self.problems = self.services.diagnostics.list();
        let lacks = problem_with_ffmpeg(&self.services).is_some();
        if std::mem::replace(&mut self.lacks_ffmpeg, lacks) && !lacks {
            self.retry_playing(cx);
        }
        cx.notify();
    }

    fn follow_settings(&mut self, cx: &mut Context<Self>) {
        let settings: RecorderSettings = self.services.settings.get();
        let moved = settings.output_dir != self.settings.output_dir;
        self.settings = settings;
        if moved {
            self.scan_recordings(cx);
        }
        cx.notify();
    }

    /// Gives this the keyboard with the next picture.
    fn focus_on(&mut self, focus: &FocusHandle, cx: &mut Context<Self>) {
        self.next_focus = Some(focus.clone());
        cx.notify();
    }

    fn is_recording(&self) -> bool {
        self.state.phase != Phase::Idle
    }

    /// Does something with the recorder, if it runs, and shows at once what came of it.
    fn control(&mut self, act: impl FnOnce(&Services, &RecorderHandle), cx: &mut Context<Self>) {
        if let Ok(recorder) = &self.recorder {
            act(&self.services, recorder);
            self.state = recorder.state();
        }
        cx.notify();
    }

    /// The buttons for the instant replay and for the running recording. There is none that starts one: that is
    /// done on the page Recorder.
    fn render_controls(&self, is_tight: bool, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Ok(recorder) = self.recorder.as_ref() else {
            return Vec::new();
        };
        let (phase, shortcuts) = (self.state.phase, &self.shortcuts);
        let replay = controls::replay_button(recorder, &self.state, is_tight, shortcuts, cx);
        if !self.is_recording() {
            return replay.into_iter().collect();
        }
        let running = controls::render_running(recorder, phase, shortcuts, CONTEXT, cx);
        let stop = controls::stop_button(is_tight, shortcuts, CONTEXT, cx).on_click(cx.listener(
            |this, _, _, cx| {
                // Not `toggle`: the recording may have ended a moment ago, and nobody wants a new one then.
                this.control(|_, recorder| drop(recorder.stop()), cx);
            },
        ));
        replay
            .into_iter()
            .chain(running)
            .chain([stop.into_any_element()])
            .collect()
    }

    /// What is wrong, and what is given below it.
    fn below_banners(&self, content: AnyElement, cx: &Context<Self>) -> AnyElement {
        let notes = problem_notes(&self.problems, &self.ffmpeg, cx);
        frame::below_banners(frame::banners(notes, true, cx), content, &self.room, cx)
    }

    /// Shows this state of the recorder until it reports another, for tests and pictures.
    #[cfg(any(test, feature = "test-support"))]
    pub fn pretend(&mut self, state: RecorderState, cx: &mut Context<Self>) {
        self.state = state;
        cx.notify();
    }

    /// How often the list was drawn, for tests.
    pub fn list_renders(&self, cx: &App) -> usize {
        self.list.read(cx).renders()
    }
}

impl Drop for MediaPage {
    fn drop(&mut self) {
        // A window that closes does not call `shown`.
        self.services.media.take_back_all();
    }
}

impl Render for MediaPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let color = cx.tokens().text;
        let page = div()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .text_size(u(size::BODY))
            .text_color(color)
            .on_action(cx.listener(|this, _: &ToggleRecording, _, cx| {
                this.control(controls::toggle, cx);
            }))
            .on_action(cx.listener(|this, _: &TogglePause, _, cx| {
                this.control(|_, recorder| controls::toggle_pause(recorder), cx);
            }))
            .on_action(cx.listener(|this, _: &SetMark, _, cx| {
                this.control(|_, recorder| controls::mark(recorder), cx);
            }))
            .on_action(cx.listener(|this, _: &OpenFile, _, _| {
                this.services.request(Request::OpenFile);
            }));
        self.follow_player(window, cx);
        if self.focus.contains_focused(window, cx) {
            self.last_focus = window.focused(cx);
        }
        if let Some(focus) = self.next_focus.take() {
            // A question keeps the keyboard until it is answered.
            if window.has_active_dialog(cx) {
                self.last_focus = Some(focus);
            } else {
                window.defer(cx, move |window, cx| focus.focus(window, cx));
            }
        }
        let content = match self.view {
            View::Recordings => self.render_recordings(window, cx),
            View::Files => self.files.clone().into_any_element(),
        };
        let content = match is_stacked(window) || self.view == View::Files {
            true => self.below_banners(content, cx),
            false => {
                // The list never moves, whatever is wrong.
                let main = self.below_banners(content, cx);
                let list = self.list.clone();
                let list = list.cached(StyleRefinement::default().size_full());
                frame::beside_list(list, main, cx)
            }
        };
        let mut scaffold = PageScaffold::new(Self::TITLE);
        if controls::has_status(&self.state) {
            // In the header, or the list would move when a recording begins and ends. There is only room for the
            // time and what is wrong; the tooltip has the rest.
            scaffold = scaffold.action(controls::render_status(&self.state, None, true, cx));
        }
        let is_tight = page_width(window) < TIGHT_BELOW;
        for control in self.render_controls(is_tight, cx) {
            scaffold = scaffold.action(control);
        }
        let title = "Open File\u{2026}";
        let open = page_action(
            "open-file",
            title,
            Some("folder-open"),
            Weight::Side,
            is_tight,
            cx,
        );
        let open = open
            .tooltip_with_keys(title, &OpenFile, CONTEXT, cx)
            .on_click(cx.listener(|this, _, _, _| this.services.request(Request::OpenFile)));
        let scaffold = scaffold.action(open).views(self.views(cx));
        page.child(scaffold.content(content))
    }
}

#[cfg(test)]
mod tests {
    use crate::assets::{assert_icon_exists, icons_in};
    use core::prelude::v1::test;

    /// A missing one would just not be there.
    #[test]
    fn every_icon_exists() {
        let sources = [
            include_str!("files.rs"),
            include_str!("library.rs"),
            include_str!("mod.rs"),
            include_str!("moving.rs"),
            include_str!("recordings.rs"),
            include_str!("timeline.rs"),
            include_str!("versions.rs"),
            include_str!("player/actions.rs"),
            include_str!("player/editing.rs"),
            include_str!("player/effects.rs"),
            include_str!("player/effects_panel.rs"),
            include_str!("player/keys.rs"),
            include_str!("player/mod.rs"),
            include_str!("player/saving.rs"),
            include_str!("player/stage.rs"),
            include_str!("player/text_panel.rs"),
            include_str!("player/texts.rs"),
            include_str!("player/tracks.rs"),
            include_str!("player/transport.rs"),
        ];
        let mut names: Vec<&str> = sources.into_iter().flat_map(icons_in).collect();
        assert!(names.contains(&"ellipsis"), "the search still finds them");
        // Chosen by a match.
        names.extend([
            "audio-lines",
            "bold",
            "bookmark",
            "chevron-down",
            "chevron-right",
            "clapperboard",
            "ellipsis",
            "external-link",
            "eye",
            "eye-off",
            "film",
            "folder-x",
            "highlighter",
            "italic",
            "maximize",
            "minimize",
            "pause",
            "play",
            "plus",
            "redo-2",
            "rotate-ccw",
            "scissors",
            "square",
            "step-back",
            "step-forward",
            "text-wrap",
            "trash",
            "triangle-alert",
            "type",
            "undo-2",
            "video",
            "video-off",
            "volume-2",
            "volume-x",
            "zoom-in",
            "zoom-out",
        ]);
        names.into_iter().for_each(assert_icon_exists);
    }
}
