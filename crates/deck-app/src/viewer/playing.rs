//! Videos and sounds in the viewer. The [player of the recordings](RecordingPlayer) reads and controls them; this puts
//! it onto the stage, and the buttons of the viewer into its row.
//!
//! What was there before stays until there is a picture, as with pictures. A video begins at once, and pauses while
//! nobody can see the window. A sound goes on.

use super::edit::clip::no_gif;
use super::edit::save::SaveAct;
use super::menu::{Act, Goal};
use super::{State, ViewerView};
use crate::pages::media::{Around, PlayerRequest, Press, RecordingPlayer};
use crate::services::viewer::{ViewError, png_of_video};
use crate::services::{Services, sentence};
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::icon;
use deck_media::kind::Kind;
use deck_media::{Source, Turn};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

/// The video or the sound on the stage, or on its way there.
pub(super) struct Clip {
    pub kind: Kind,
    pub player: Entity<RecordingPlayer>,
    /// It was stopped because nobody could see it.
    waits: bool,
    _events: [Subscription; 2],
}

impl Clip {
    /// Whether there is something to see.
    pub fn has_video(&self, cx: &App) -> bool {
        self.kind != Kind::Sound && !self.player.read(cx).is_only_sound()
    }
}

impl ViewerView {
    /// Plays the current file as soon as it is read.
    pub(super) fn begin_clip(&mut self, source: &Source, kind: Kind, cx: &mut Context<Self>) {
        let Some(file) = source.file() else {
            return;
        };
        // It may have been asked for twice while it is being opened.
        if self.clip.is_some() {
            return;
        }
        let turn = self.turn_of(source);
        self.clip = Some(self.play_file(file.to_owned(), kind, turn, cx));
        cx.notify();
    }

    /// A player for a file, which begins as soon as that is read.
    pub(super) fn play_file(
        &self,
        file: PathBuf,
        kind: Kind,
        turn: Turn,
        cx: &mut Context<Self>,
    ) -> Clip {
        let services = Services::global(cx).clone();
        let view = cx.weak_entity();
        let around: Around = Rc::new(move |has_video, _, cx| {
            // Fails when the viewer is gone, and this with the next picture.
            let around = view.update(cx, |view, cx| view.buttons_around(has_video, cx));
            around.unwrap_or_default()
        });
        // As it does while it is looked at.
        let how = (turn, self.loops || kind == Kind::Animation);
        let focus = self.focus.clone();
        let player = cx.new(|cx| RecordingPlayer::of_file(services, file, how, focus, around, cx));
        let events = [
            cx.observe(&player, |this, _, cx| this.follow_clip(cx)),
            cx.subscribe(&player, move |this, _, request, cx| match request {
                PlayerRequest::Failed(error) if kind == Kind::Animation => {
                    this.gif_not_edited(no_gif(error), cx);
                }
                PlayerRequest::Failed(error) => {
                    // What was changed is kept when this is dropped.
                    this.clip_editing = None;
                    this.fail(Arc::new(ViewError::Clip(kind, error.clone())), cx);
                }
                PlayerRequest::SaveFile { elsewhere } => {
                    let act = match elsewhere {
                        true => SaveAct::Elsewhere,
                        false => SaveAct::Version,
                    };
                    this.wants_save = Some(act);
                    cx.notify();
                }
                PlayerRequest::Open(_) | PlayerRequest::Changed => {}
            }),
        ];
        Clip {
            kind,
            player,
            waits: false,
            _events: events,
        }
    }

    /// Lets go of what was there before once there is something of the new file.
    fn follow_clip(&mut self, cx: &mut Context<Self>) {
        let Some(clip) = &self.clip else {
            return;
        };
        if clip.kind != Kind::Animation {
            self.loops = clip.player.read(cx).is_looping();
        }
        self.follow_clip_edit(cx);
        let Some(clip) = &self.clip else {
            return;
        };
        let player = clip.player.read(cx);
        if let Some(why) = player.why_no_picture() {
            if clip.kind == Kind::Animation {
                let why = sentence(&why);
                return self.gif_not_edited(format!("The GIF can't be edited. {why}"), cx);
            }
            return self.fail(Arc::new(ViewError::NoPictures(why)), cx);
        }
        if player.has_begun() && !matches!(self.state, State::Clip) {
            self.state = State::Clip;
            self.playing = None;
            self.shown = None;
            self.late = None;
        }
        cx.notify();
    }

    /// The window can be seen again, or not any more.
    pub(super) fn seen(&mut self, is_seen: bool, cx: &mut Context<Self>) {
        let Some(clip) = &mut self.clip else {
            return;
        };
        if is_seen {
            if std::mem::take(&mut clip.waits) {
                let player = clip.player.clone();
                player.update(cx, |player, cx| {
                    if !player.is_playing() {
                        player.toggle_play(cx);
                    }
                });
            }
        } else if clip.kind != Kind::Sound {
            clip.waits |= clip.player.update(cx, RecordingPlayer::pause);
        }
    }

    /// Does what a key or a button of the player stands for. False if nothing is played.
    pub(super) fn press_clip(
        &mut self,
        press: Press,
        is_held: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(clip) = &mut self.clip else {
            return false;
        };
        clip.waits = false;
        let player = clip.player.clone();
        player.update(cx, |player, cx| player.press(press, is_held, window, cx))
    }

    /// The buttons before and after those of the player, which is being drawn and so tells whether it `has_video`.
    fn buttons_around(&mut self, has_video: bool, cx: &mut Context<Self>) -> [Vec<AnyElement>; 2] {
        let is_editing = self.is_editing();
        let mut before = Vec::new();
        if self.count() > 1 && !is_editing {
            before = self.next_buttons(cx);
        }
        let mut after = Vec::new();
        let is_video = (self.clip.as_ref()).is_some_and(|clip| clip.kind == Kind::Video);
        // While it is edited they are with everything else that is changed.
        if has_video && is_video && !is_editing {
            after = self.turn_buttons(cx);
        }
        after.push(self.full_screen_button(cx));
        [before, after]
    }

    /// The controls, and what is worth knowing about the file below them.
    pub(super) fn render_clip_bar(&self, cx: &App) -> Option<AnyElement> {
        let player = self.clip.as_ref()?.player.read(cx);
        let tokens = cx.tokens();
        let remarks = player
            .remarks()
            .into_iter()
            .enumerate()
            .map(|(at, remark)| {
                div()
                    .id(("remark", at))
                    .role(Role::Note)
                    .aria_label(remark.clone())
                    .test_support()
                    .text_size(u(text::SMALL))
                    .line_height(u(16.0))
                    .text_color(tokens.text_secondary)
                    .child(remark)
            });
        let bar = div()
            .flex_1()
            .min_w_0()
            .p(u(6.0))
            .flex()
            .flex_col()
            .gap(u(4.0))
            .child(player.transport_view())
            .children(remarks);
        Some(bar.into_any_element())
    }

    /// The video, or what a sound is called.
    pub(super) fn render_clip(&self, cx: &App) -> Option<AnyElement> {
        let clip = self.clip.as_ref()?;
        let player = clip.player.read(cx);
        if clip.has_video(cx) {
            let stage = div().absolute().inset_0().child(player.stage_view());
            return Some(stage.into_any_element());
        }
        if !matches!(self.state, State::Clip) {
            return None;
        }
        let tokens = cx.tokens();
        let about = player.about();
        let name = || self.name().unwrap_or_default();
        let title = about.title.clone().map_or_else(name, SharedString::from);
        let from = [&about.artist, &about.album];
        let from: Vec<&str> = from.into_iter().flatten().map(String::as_str).collect();
        let from = from.join(" \u{b7} ");
        let label = match from.is_empty() {
            true => title.clone(),
            false => format!("{title}, {from}").into(),
        };
        let line = || div().max_w_full().truncate();
        let sound = div()
            .id("sound")
            .role(Role::Image)
            .aria_label(label)
            .test_support()
            .absolute()
            .inset_0()
            // The bar is always there, or below this while it is edited.
            .pb(u(if self.is_editing() { 0.0 } else { 72.0 }))
            .px(u(24.0))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(u(4.0))
            .child(
                div()
                    .mb(u(8.0))
                    .child(icon("audio-lines", 40.0, tokens.text_secondary)),
            )
            .child(
                line()
                    .text_size(u(text::TITLE))
                    .font_weight(FontWeight::MEDIUM)
                    .child(title),
            )
            .when(!from.is_empty(), |this| {
                this.child(line().text_color(tokens.text_secondary).child(from))
            });
        Some(sound.into_any_element())
    }

    /// Copies the picture that is shown, in its full size.
    pub(super) fn copy_from_video(&mut self, cx: &mut Context<Self>) {
        let whole = self.clip.as_ref();
        let whole = whole.and_then(|clip| clip.player.read(cx).whole_picture());
        let Some(whole) = whole else {
            return;
        };
        let png = cx.background_spawn(async move { png_of_video(&whole) });
        self.copy_png(png, None, cx);
    }

    /// Turns the video for the eye.
    pub(super) fn turn_clip(&self, turn: Turn, cx: &mut Context<Self>) {
        if let Some(clip) = self.clip.as_ref().filter(|clip| clip.kind == Kind::Video) {
            clip.player
                .update(cx, |player, cx| player.set_turn(turn, cx));
        }
    }

    /// The player, while a video or a sound is on the stage. For tests, too.
    pub fn player(&self) -> Option<Entity<RecordingPlayer>> {
        let clip = self.clip.as_ref()?;
        matches!(self.state, State::Clip).then(|| clip.player.clone())
    }
}

/// Buttons to the other files.
pub(super) const NEXT: [(&str, &str, Act); 2] = [
    ("previous", "chevron-left", Act::Go(Goal::Previous)),
    ("next", "chevron-right", Act::Go(Goal::Next)),
];

/// Buttons that turn what is shown.
pub(super) const TURN: [(&str, &str, Act); 2] = [
    ("turn-left", "rotate-ccw", Act::Turn(-1)),
    ("turn-right", "rotate-cw", Act::Turn(1)),
];
