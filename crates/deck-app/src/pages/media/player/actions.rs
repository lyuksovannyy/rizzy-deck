//! What can be done with one video, sound or text: the same for its button, its keys and the menu that a right
//! click opens.

use super::effects::{Tab, Target};
use super::keys::{Press, key_of};
use super::texts::TextAct;
use super::{PlayerRequest, RecordingPlayer};
use crate::builtin_keys::BuiltinKey;
use crate::ui::keyed_danger;
use crate::ui::keyed_item;
use deck_recorder::takes::{Part, Sound, Tile, TrackView};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::*;
use std::path::PathBuf;

/// Something the user does with a video or sound.
#[derive(Debug, Clone, PartialEq)]
pub enum Act {
    /// Shows the video at this place in the take alone, or all again if it already is.
    ShowOnly(usize),
    /// Turns the video at this place on or off.
    SwitchVideo(usize),
    /// Mutes the sound at this place, or makes it heard again.
    SwitchSound(usize),
    /// Makes the selected video wider by so much.
    Resize(f32),
    /// Opens a file or a folder with another program.
    Open(PathBuf),
    /// Opens the effects on this.
    ShowEffects(Target),
    /// Leaves a video or sound out of what is saved, or takes it in again.
    KeepOrLeave(Target),
    ResetEffects(Target),
    ResetAllEffects,
    /// Puts a text on the video at this place in the take.
    AddText(usize),
    /// Does this with the text that has this id.
    Text(String, TextAct),
    /// Puts the text with this id on the video at this place.
    MoveTextTo(String, usize),
}

/// An action as it is offered.
#[derive(Debug, Clone)]
pub struct Offer {
    pub title: SharedString,
    /// The key that does the same.
    pub key: Option<&'static BuiltinKey>,
    /// It takes something away.
    pub is_danger: bool,
    pub act: Act,
}

impl Offer {
    pub fn new(title: impl Into<SharedString>, act: Act) -> Self {
        Self {
            title: title.into(),
            key: None,
            is_danger: false,
            act,
        }
    }
}

/// What a menu is about, by its place in the take, or in the texts of the edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    Video(usize),
    Sound(usize),
    Text(usize),
    /// All of the recording.
    Whole,
}

impl RecordingPlayer {
    /// Turning a video on or off.
    pub(super) fn video_switch(&self, at: usize, tile: &Tile) -> Offer {
        let title = match self.view.is_shown(&tile.id, tile.is_on) {
            true => "Hide",
            false => "Show",
        };
        Offer::new(title, Act::SwitchVideo(at))
    }

    pub(super) fn is_heard(&self, sound: &Sound) -> bool {
        self.view.is_shown(&sound.id, sound.is_on) && !self.view.track(&sound.id).is_muted
    }

    /// Muting a sound or the opposite.
    pub(super) fn sound_switch(&self, at: usize, sound: &Sound) -> Offer {
        let title = match self.is_heard(sound) {
            true => "Mute",
            false => "Unmute",
        };
        Offer::new(title, Act::SwitchSound(at))
    }

    /// What can be done with it now, in groups.
    fn offers(&self, entry: Entry) -> Vec<Vec<Offer>> {
        let Some(take) = &self.take else {
            return Vec::new();
        };
        // Then its files can still be opened.
        let can_play = !self.has_failed();
        let mut groups = Vec::new();
        let parts = match entry {
            Entry::Video(at) => {
                let Some(tile) = take.tiles.get(at) else {
                    return groups;
                };
                if can_play {
                    groups.extend(self.arranging_offers(at));
                    groups.push(self.showing_offers(at, tile));
                    groups.extend(self.adding_offer(at).map(|offer| vec![offer]));
                    groups.extend(self.effect_offers(Target::Video(at)));
                }
                &tile.parts[..]
            }
            Entry::Sound(at) => {
                let Some(sound) = take.sounds.get(at) else {
                    return groups;
                };
                if can_play {
                    groups.push(vec![self.sound_switch(at, sound)]);
                    groups.extend(self.effect_offers(Target::Sound(at)));
                }
                own(sound)
            }
            Entry::Text(at) => return self.text_offers(at),
            Entry::Whole => return self.effect_offers(Target::Whole),
        };
        if self.session().is_some() {
            groups.extend(opening(parts).map(|offer| vec![offer]));
        }
        groups
    }

    fn arranging_offers(&self, at: usize) -> Option<Vec<Offer>> {
        let selected = self.arranging.as_ref()?.selected;
        (selected == Some(at)).then(|| {
            [("Make larger", 10.0), ("Make smaller", -10.0)]
                .map(|(title, by)| Offer {
                    key: key_of(Press::Resize(by)),
                    ..Offer::new(title, Act::Resize(by))
                })
                .into()
        })
    }

    fn showing_offers(&self, at: usize, tile: &Tile) -> Vec<Offer> {
        let mut offers = Vec::new();
        let videos = self.videos();
        if self.arranging.is_some() {
            // There the numbers select.
        } else if self.solo == Some(at) {
            offers.push(Offer {
                key: key_of(Press::All),
                ..Offer::new("Show all videos", Act::ShowOnly(at))
            });
        } else if videos.len() > 1 && videos.contains(&at) {
            let rank = (0..videos.len()).find(|rank| self.ranked(*rank) == Some(at));
            offers.push(Offer {
                key: rank.and_then(|rank| key_of(Press::Video(rank))),
                ..Offer::new("Show only this video", Act::ShowOnly(at))
            });
        }
        if self.session().is_some() {
            offers.push(self.video_switch(at, tile));
        }
        let sounds = self.take.iter().flat_map(|take| take.sounds.iter());
        // Those of a composed video beside its mix are off at first, and would only double it.
        let mut with_it = sounds.enumerate().filter(|(_, sound)| {
            sound.in_tile.as_ref() == Some(&tile.id) && sound.is_on == tile.is_on
        });
        if let Some((sound_at, sound)) = with_it.next() {
            let title = match self.is_heard(sound) {
                true => "Mute its sound",
                false => "Unmute its sound",
            };
            offers.push(Offer::new(title, Act::SwitchSound(sound_at)));
        }
        offers
    }

    /// Does it, whoever asked for it.
    pub(super) fn act(&mut self, act: &Act, cx: &mut Context<Self>) {
        let take = self.take.clone();
        match act {
            Act::ShowOnly(at) => self.show_alone(Some(*at), cx),
            Act::SwitchVideo(at) => {
                let Some(tile) = take.as_ref().and_then(|take| take.tiles.get(*at)) else {
                    return;
                };
                let is_shown = !self.view.is_shown(&tile.id, tile.is_on);
                self.solo = None;
                if !is_shown
                    && let Some(arranging) = &mut self.arranging
                    && arranging.selected == Some(*at)
                {
                    arranging.selected = None;
                }
                self.change(&tile.id, cx, |track| {
                    track.is_shown = (is_shown != tile.is_on).then_some(is_shown);
                });
            }
            Act::SwitchSound(at) => {
                let Some(sound) = take.as_ref().and_then(|take| take.sounds.get(*at)) else {
                    return;
                };
                let is_heard = !self.is_heard(sound);
                self.change(&sound.id, cx, |track| hear(track, sound.is_on, is_heard));
            }
            Act::Resize(by) => {
                self.grow(*by, cx);
            }
            Act::ShowEffects(target) => {
                self.choose_target(*target, cx);
                self.open_tab(Tab::Effects, cx);
            }
            Act::KeepOrLeave(target) => self.keep_or_leave(*target, cx),
            Act::ResetEffects(target) => self.reset_effects(*target, cx),
            Act::ResetAllEffects => self.reset_all_effects(cx),
            Act::AddText(at) => self.add_text(*at, cx),
            Act::Text(id, act) => self.act_on_text(id, *act, cx),
            Act::MoveTextTo(id, at) => self.move_text_to(id, *at, cx),
            Act::Open(file) => cx.emit(PlayerRequest::Open(file.clone())),
        }
    }

    /// The menu of a video, a sound or a text. It selects a text, and a video while they are arranged.
    pub(super) fn entry_menu(
        player: &WeakEntity<Self>,
        entry: Entry,
        menu: PopupMenu,
        cx: &mut App,
    ) -> PopupMenu {
        let groups = player.update(cx, |player, cx| {
            if let (Entry::Video(at), true) = (entry, player.arranging.is_some())
                && player.videos().contains(&at)
                && let Some(arranging) = &mut player.arranging
            {
                arranging.selected = Some(at);
                cx.notify();
            }
            if let Entry::Text(at) = entry {
                player.pick_text(at, cx);
            }
            player.offers(entry)
        });
        // It is gone, and so is what the menu is about.
        let groups = groups.unwrap_or_default();
        let groups = groups.into_iter().filter(|group| !group.is_empty());
        groups.enumerate().fold(menu, |menu, (index, group)| {
            let menu = match index {
                0 => menu,
                _ => menu.separator(),
            };
            group.into_iter().fold(menu, |menu, offer| {
                let item = match offer.key {
                    Some(key) if offer.is_danger => keyed_danger(offer.title, key.keys),
                    Some(key) => keyed_item(offer.title, key.keys),
                    None => PopupMenuItem::new(offer.title),
                };
                let player = player.clone();
                menu.item(item.on_click(move |_, window, cx| {
                    // Fails when the player is gone.
                    let _ = player.update(cx, |player, cx| {
                        // So that the keys go on working, and Space plays.
                        player.focus.focus(window, cx);
                        player.act(&offer.act, cx);
                    });
                }))
            })
        })
    }
}

/// What opens a video or sound with another program: its file, or the folder if there are more.
pub(super) fn opening(parts: &[Part]) -> Option<Offer> {
    match parts {
        [part] => Some(Offer::new("Open file", Act::Open(part.file.clone()))),
        [part, ..] => {
            let folder = part.file.parent()?.to_owned();
            Some(Offer::new("Open folder", Act::Open(folder)))
        }
        [] => None,
    }
}

/// The files that are only for this sound.
pub(super) fn own(sound: &Sound) -> &[Part] {
    match sound.in_tile {
        Some(_) => &[],
        None => &sound.parts,
    }
}

/// Makes a sound heard, or silent. One that is on by itself is only muted, so that it comes back at once;
/// one of the others is not read at all while it is off.
fn hear(track: &mut TrackView, is_on: bool, is_heard: bool) {
    track.is_muted = is_on && !is_heard;
    track.is_shown = (is_heard && !is_on).then_some(true);
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn sounds_are_muted_or_left_out() {
        let mut track = TrackView::default();
        hear(&mut track, true, false);
        assert!(track.is_muted && track.is_shown.is_none());
        hear(&mut track, true, true);
        assert_eq!(track, TrackView::default());
        hear(&mut track, false, true);
        assert_eq!(track.is_shown, Some(true));
        hear(&mut track, false, false);
        assert_eq!(track, TrackView::default());
    }
}
