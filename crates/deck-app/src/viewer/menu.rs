//! What can be done in the viewer: the same for its keys, its buttons and its menu.

use super::keys::key_of;
use super::picture::Zoom;
use super::{State, ViewerView};
use crate::builtin_keys::BuiltinKey;
use crate::shell::Wanted;
use crate::ui::{does, keyed_item};
use deck_core::APP_NAME;
use deck_media::kind::{Reader, by_name};
use gpui_kit::component::menu::PopupMenu;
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
    /// Reads the text or the code in the picture.
    Read(Wanted),
    /// Makes it larger or smaller by one step.
    Zoom(bool),
    Fit,
    /// One pixel of the picture for each of the screen.
    FullSize,
    /// Turns it by so many quarters to the right.
    Turn(i8),
    Play,
    /// Lets an animation begin anew at its end, or not.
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
}

impl Offer {
    fn new(title: impl Into<SharedString>, act: Act) -> Self {
        Self {
            title: title.into(),
            act,
            key: key_of(act),
            is_on: false,
        }
    }

    fn on(self, is_on: bool) -> Self {
        Self { is_on, ..self }
    }
}

impl ViewerView {
    /// What can be done now, in groups.
    pub(super) fn offers(&self) -> Vec<Vec<Offer>> {
        let mut groups = vec![vec![Offer::new("Open File\u{2026}", Act::Open)]];
        let has_picture = self.shown.is_some() && matches!(self.state, State::Picture);
        let mut about = Vec::new();
        if has_picture {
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
        let full = match self.is_full {
            true => "Leave Full Screen",
            false => "Full Screen",
        };
        groups.push(vec![Offer::new(full, Act::FullScreen)]);
        groups.push(vec![Offer::new(format!("Open {APP_NAME}"), Act::OpenDeck)]);
        groups.retain(|group| !group.is_empty());
        groups
    }

    /// Whether the scanner knows the format. What is in memory comes from the clipboard history, which it reads.
    fn can_be_read(&self) -> bool {
        match self.file() {
            Some(file) => !by_name(file).is_some_and(|it| it.reader == Reader::Drawing),
            None => self.current.as_ref().is_some_and(|it| it.entry.is_some()),
        }
    }
}

/// Fills a menu with what can be done.
pub(super) fn fill(view: &Entity<ViewerView>, menu: PopupMenu, cx: &App) -> PopupMenu {
    let groups = view.read(cx).offers();
    let mut menu = menu;
    for (index, group) in groups.into_iter().enumerate() {
        if index > 0 {
            menu = menu.separator();
        }
        for offer in group {
            let act = offer.act;
            let key = offer.key.and_then(|key| key.shown(cx));
            let item = keyed_item(offer.title, key).checked(offer.is_on);
            menu = menu.item(does(view, item, move |view, window, cx| {
                view.perform(act, window, cx);
            }));
        }
    }
    menu
}
