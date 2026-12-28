//! What can be done in the viewer: the same for its keys, its buttons and its menu.

use super::keys::key_of;
use super::picture::Zoom;
use super::{State, ViewerView};
use crate::builtin_keys::BuiltinKey;
use crate::pages::media::{Press, key_of as key_of_player};
use crate::services::viewer::can_be_scanned;
use crate::shell::Wanted;
use crate::ui::{does, keyed_item};
use deck_core::APP_NAME;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::*;

/// Which file to go to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Goal {
    Next,
    Previous,
    First,
    Last,
}

/// Something the user does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Act {
    Go(Goal),
    /// To the next file or the one before, or along a picture that is larger than the stage.
    Sideways(i8),
    /// Along such a picture, up or down.
    Up(i8),
    /// Lets the user choose a file.
    Open,
    Copy,
    CopyPath,
    ShowInFolder,
    /// Asks for another name for the file.
    Rename,
    /// Moves the file into the trash.
    Delete,
    /// Takes back what was done last to a file.
    Undo,
    /// Shows the recording that the file belongs to.
    OpenInMedia,
    /// Reads the text or the code in the picture.
    Read(Wanted),
    /// Makes it larger or smaller by one step.
    Zoom(bool),
    Fit,
    /// One pixel of the picture for each of the screen.
    FullSize,
    /// Turns it by so many quarters to the right.
    Turn(i8),
    /// Tries again to show the file.
    Again,
    /// Something that the player does.
    Clip(Press),
    /// Plays this one of the sounds of a video, and no other.
    Sound(usize),
    Play,
    /// Lets an animation, a video or a sound begin anew at its end, or not.
    Loop,
    /// Shows the next picture of an animation, or the one before.
    Frame(i8),
    FullScreen,
    OpenDeck,
    /// One step back: full screen, then the window.
    Back,
    Close,
}

/// An action as it is offered.
#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    pub title: SharedString,
    pub act: Act,
    /// The key that does the same.
    pub key: Option<&'static BuiltinKey>,
    /// Whether it is how things are now, for what can be that.
    pub is_on: bool,
    /// Why it is impossible now.
    pub why_not: Option<&'static str>,
}

impl Offer {
    fn new(title: impl Into<SharedString>, act: Act) -> Self {
        Self {
            title: title.into(),
            act,
            key: key_of(act),
            is_on: false,
            why_not: None,
        }
    }

    fn on(self, is_on: bool) -> Self {
        Self { is_on, ..self }
    }

    fn unless(self, why_not: Option<&'static str>) -> Self {
        Self { why_not, ..self }
    }
}

impl ViewerView {
    /// What can be done now, in groups.
    pub(super) fn offers(&self, cx: &App) -> Vec<Vec<Offer>> {
        let has_video = matches!(self.state, State::Clip)
            && (self.clip.as_ref()).is_some_and(|clip| clip.has_video(cx));
        let mut groups = vec![vec![Offer::new("Open File\u{2026}", Act::Open)]];
        let has_picture = self.shown.is_some() && matches!(self.state, State::Picture);
        let mut about = Vec::new();
        if has_picture || has_video {
            about.push(Offer::new("Copy", Act::Copy));
        }
        if self.file().is_some() {
            about.push(Offer::new("Copy Path", Act::CopyPath));
            if !self.is_gone() {
                about.push(Offer::new("Show in Folder", Act::ShowInFolder));
            }
        }
        groups.push(about);
        if has_picture && self.can_be_read() {
            groups.push(vec![
                Offer::new("Copy Text from Picture", Act::Read(Wanted::Text)),
                Offer::new("Scan QR Code", Act::Read(Wanted::Code)),
            ]);
        }
        if has_picture {
            let zoom = self.placement.zoom;
            groups.push(vec![
                Offer::new("Fit", Act::Fit).on(zoom == Zoom::Fit),
                Offer::new("100 %", Act::FullSize).on(zoom == Zoom::At(1.0)),
                Offer::new("Turn Left", Act::Turn(-1)),
                Offer::new("Turn Right", Act::Turn(1)),
            ]);
        }
        if let Some(playing) = self.playing.as_ref().filter(|playing| playing.moves()) {
            let play = if playing.is_on { "Pause" } else { "Play" };
            groups.push(vec![
                Offer::new(play, Act::Play),
                Offer::new("Loop", Act::Loop).on(playing.is_looping),
            ]);
        }
        if let (State::Clip, Some(clip)) = (&self.state, &self.clip) {
            let player = clip.player.read(cx);
            let play = if player.is_playing() { "Pause" } else { "Play" };
            let of_player = |title: &'static str, press| Offer {
                key: key_of_player(press),
                ..Offer::new(title, Act::Clip(press))
            };
            groups.push(vec![
                of_player(play, Press::Play),
                Offer::new("Loop", Act::Loop).on(player.is_looping()),
                of_player("Mute", Press::Mute).on(player.is_muted()),
            ]);
        }
        if has_video {
            groups.push(vec![
                Offer::new("Turn Left", Act::Turn(-1)),
                Offer::new("Turn Right", Act::Turn(1)),
            ]);
        }
        let full = match self.is_full {
            true => "Leave Full Screen",
            false => "Full Screen",
        };
        groups.push(vec![Offer::new(full, Act::FullScreen)]);
        let mut change = Vec::new();
        if self.file().is_some() && !self.is_gone() {
            let why_not = self.why_not_touch();
            change.push(Offer::new("Rename\u{2026}", Act::Rename).unless(why_not));
            change.push(Offer::new("Move to Trash", Act::Delete).unless(why_not));
            if self.listed_recording(cx).is_some() {
                change.push(Offer::new("Open in Media", Act::OpenInMedia));
            }
        }
        if let Some(way) = self.ways.last() {
            change.push(Offer::new(way.title(), Act::Undo));
        }
        groups.push(change);
        groups.push(vec![Offer::new(format!("Open {APP_NAME}"), Act::OpenDeck)]);
        groups.retain(|group| !group.is_empty());
        groups
    }

    /// Whether the scanner knows the format. What is in memory comes from the clipboard history, which it reads.
    fn can_be_read(&self) -> bool {
        match self.file() {
            Some(file) => can_be_scanned(file),
            None => self.current.as_ref().is_some_and(|it| it.entry.is_some()),
        }
    }
}

/// Fills a menu with what can be done.
pub(super) fn fill(
    view: &Entity<ViewerView>,
    menu: PopupMenu,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let groups = view.read(cx).offers(cx);
    let clip = view.read(cx).clip.as_ref();
    let sounds = clip.map_or_else(Vec::new, |clip| clip.player.read(cx).sounds_of_file());
    // It is longer than the smallest window is high, and what does not fit could not be reached.
    let room = window.viewport_size().height - px(16.0);
    let mut menu = menu.max_h(room).scrollable(true);
    for (index, group) in groups.into_iter().enumerate() {
        if index > 0 {
            menu = menu.separator();
        }
        for offer in group {
            let act = offer.act;
            let key = offer.key.and_then(|key| key.shown(cx));
            let item = keyed_item(offer.title, key)
                .checked(offer.is_on)
                .disabled(offer.why_not.is_some());
            menu = menu.item(does(view, item, move |view, window, cx| {
                view.perform(act, window, cx);
            }));
            if act == Act::Clip(Press::Mute) && !sounds.is_empty() {
                let (view, sounds) = (view.clone(), sounds.clone());
                menu = menu.submenu("Sound", window, cx, move |menu, _, _| {
                    let sounds = sounds.iter().cloned().enumerate();
                    sounds.fold(menu, |menu, (at, sound)| {
                        let item = PopupMenuItem::new(sound.title).checked(sound.is_on);
                        menu.item(does(&view, item, move |view, window, cx| {
                            view.perform(Act::Sound(at), window, cx);
                        }))
                    })
                });
            }
        }
    }
    menu
}
