//! What can be done in the viewer: the same for its keys, its buttons and its menu.

use super::edit::EditAct;
use super::keys::{key_of, title_of};
use super::picture::Zoom;
use super::{State, ViewerView};
use crate::builtin_keys::BuiltinKey;
use crate::pages::media::{Press, key_of as key_of_player, title_of as title_of_player};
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
    /// Begins to change the picture.
    Edit,
    /// Something that is done to the picture while it is changed.
    Editor(EditAct),
    /// Goes back to looking at the file.
    StopEditing,
    /// Shows the list of versions, or not.
    Versions,
    /// Lets the user choose a file.
    Open,
    Copy,
    CopyPath,
    ShowInFolder,
    /// Saves the picture of a video that is shown now.
    SaveFrame,
    /// Puts a sound onto the soundboard.
    AddToSoundboard,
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
    pub why_not: Option<SharedString>,
}

impl Offer {
    pub(super) fn new(title: impl Into<SharedString>, act: Act) -> Self {
        Self {
            title: title.into(),
            act,
            key: key_of(act),
            is_on: false,
            why_not: None,
        }
    }

    pub(super) fn on(self, is_on: bool) -> Self {
        Self { is_on, ..self }
    }

    pub(super) fn unless(self, why_not: Option<impl Into<SharedString>>) -> Self {
        Self {
            why_not: why_not.map(Into::into),
            ..self
        }
    }
}

impl ViewerView {
    /// What can be done now, in groups.
    pub(super) fn offers(&self, cx: &App) -> Vec<Vec<Offer>> {
        if self.clip_editing.is_some() {
            return self.offers_of_clip_editor(cx);
        }
        if self.is_editing() {
            return self.offers_of_editor();
        }
        let has_video = matches!(self.state, State::Clip)
            && (self.clip.as_ref()).is_some_and(|clip| clip.has_video(cx));
        let mut groups = vec![vec![Offer::new("Open File\u{2026}", Act::Open)]];
        let has_picture = self.shown.is_some() && matches!(self.state, State::Picture);
        let mut about = Vec::new();
        if let Some(edit) = self.edit_offer() {
            about.push(edit);
        }
        if self.has_versions() {
            about.push(Offer::new("Versions", Act::Versions).on(self.has_list));
        }
        if has_picture || has_video {
            about.push(Offer::new("Copy", Act::Copy));
        }
        if has_video {
            about.push(Offer::new("Save This Picture\u{2026}", Act::SaveFrame));
        }
        if self.can_be_on_board() {
            about.push(Offer::new("Add to Soundboard", Act::AddToSoundboard));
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
            if has_video {
                let step = |press| Offer {
                    title: in_menu(title_of_player(press)),
                    ..of_player("", press)
                };
                groups.push([-1, 1].map(|by| step(Press::Step(by))).into());
            }
            if self.count() > 1 {
                let go = |goal| {
                    let act = Act::Go(goal);
                    Offer::new(in_menu(title_of(act)), act)
                };
                groups.push([Goal::Previous, Goal::Next].map(go).into());
            }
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

    /// Editing as it is offered, where somebody would look for it.
    pub(super) fn edit_offer(&self) -> Option<Offer> {
        let why_not = self.why_not_edit().ok()?;
        Some(Offer::new("Edit", Act::Edit).unless(why_not))
    }

    /// What can be done to the file of an entry in the list of versions.
    pub(super) fn offers_of_file(&self) -> Vec<Offer> {
        vec![
            Offer::new("Show in Folder", Act::ShowInFolder),
            Offer::new("Move to Trash", Act::Delete).unless(self.why_not_touch()),
        ]
    }

    /// The ways to save a changed picture.
    pub(super) fn save_group(&self) -> Vec<Offer> {
        let offers = self.save_offers().into_iter();
        let offer = |offer: super::edit::save::SaveOffer| {
            let act = Act::Editor(EditAct::Save(offer.act));
            Offer::new(offer.title, act).unless(offer.why_not)
        };
        offers.map(offer).collect()
    }

    /// What can be done while the picture is changed.
    fn offers_of_editor(&self) -> Vec<Vec<Offer>> {
        let of_editor = |title: &'static str, act| Offer::new(title, Act::Editor(act));
        let (can_undo, can_redo) = self.can_step();
        let nothing = |can: bool| (!can).then_some("There is nothing");
        let crop = match self.is_cropping() {
            true => vec![
                of_editor("Apply Crop", EditAct::Apply),
                Offer {
                    key: key_of(Act::Back),
                    ..of_editor("Cancel Crop", EditAct::Cancel)
                },
            ],
            false => vec![of_editor("Crop", EditAct::Crop)],
        };
        let turns = [
            Offer::new("Turn Left", Act::Turn(-1)),
            Offer::new("Turn Right", Act::Turn(1)),
            of_editor("Flip", EditAct::Flip),
        ];
        let zoom = self.placement.zoom;
        let full = match self.is_full {
            true => "Leave Full Screen",
            false => "Full Screen",
        };
        let has_file = self.file().is_some();
        let back = match has_file {
            true => "Back to the File",
            false => "Back to the Picture",
        };
        let stop = Offer {
            // Escape cancels the crop, or leaves the full screen, before it does this.
            key: key_of(Act::Back).filter(|_| !self.is_cropping() && !self.is_full),
            ..Offer::new(back, Act::StopEditing)
        };
        let mut about = vec![Offer::new("Copy", Act::Copy)];
        if has_file {
            about.push(Offer::new("Copy Path", Act::CopyPath));
            about.push(Offer::new("Show in Folder", Act::ShowInFolder));
        }
        vec![
            vec![
                of_editor("Undo", EditAct::Undo).unless(nothing(can_undo)),
                of_editor("Redo", EditAct::Redo).unless(nothing(can_redo)),
            ],
            crop.into_iter().chain(turns).collect(),
            about,
            vec![
                Offer::new("Fit", Act::Fit).on(zoom == Zoom::Fit),
                Offer::new("100 %", Act::FullSize).on(zoom == Zoom::At(1.0)),
                Offer::new(full, Act::FullScreen),
            ],
            self.save_group(),
            vec![stop],
        ]
    }

    /// Whether it is a sound that the soundboard can take, by a name that it can be told.
    fn can_be_on_board(&self) -> bool {
        let clip = self.clip.as_ref();
        let is_sound = clip.is_some_and(|clip| clip.kind == deck_media::kind::Kind::Sound);
        let name = self.file().and_then(std::path::Path::to_str);
        is_sound && matches!(self.state, State::Clip) && name.is_some()
    }

    /// Whether the scanner knows the format. What is in memory comes from the clipboard history, which it reads.
    fn can_be_read(&self) -> bool {
        match self.file() {
            Some(file) => can_be_scanned(file),
            None => self.current.as_ref().is_some_and(|it| it.entry.is_some()),
        }
    }
}

/// The title of a button as menus write it: "Next frame" is "Next Frame" there.
fn in_menu(title: &str) -> SharedString {
    let words = title.split(' ').map(|word| {
        let (first, rest) = word.split_at(word.chars().next().map_or(0, char::len_utf8));
        first.to_uppercase() + rest
    });
    words.collect::<Vec<_>>().join(" ").into()
}

/// Adds something that can be done to a menu.
pub(super) fn add(view: &Entity<ViewerView>, menu: PopupMenu, offer: Offer, cx: &App) -> PopupMenu {
    let act = offer.act;
    let key = offer.key.and_then(|key| key.shown(cx));
    let item = keyed_item(offer.title, key)
        .checked(offer.is_on)
        .disabled(offer.why_not.is_some());
    menu.item(does(view, item, move |view, window, cx| {
        view.perform(act, window, cx);
    }))
}

/// Fills the menu of the stage: with what can be done with the mark that is chosen, or with the picture.
pub(super) fn fill_stage(
    view: &Entity<ViewerView>,
    menu: PopupMenu,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    match view.read(cx).offers_of_chosen().is_empty() {
        true => fill(view, menu, window, cx),
        false => super::edit::marks::fill(view, menu, window, cx),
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
            menu = add(view, menu, offer, cx);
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
