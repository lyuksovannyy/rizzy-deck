//! Playing a single file that is no recording, for the [viewer](crate::viewer): a film or a song.
//!
//! It is the same player with the same controls. What belongs to a recording is not there: its versions, the changes to
//! it, the list of its videos and the layout. Nothing is written beside the file. The viewer draws what is around it,
//! has the keys, and says what is wrong when it cannot be played.

use super::effects::{Tab, Target};
use super::keys::{Press, pressed};
use super::{Loading, PATIENCE, Playing, RecordingPlayer, Status, When};
use crate::pages::recorder::studio::main_width;
use crate::pages::recorder::widgets::toggle_button;
use crate::services::Services;
use crate::services::viewer::PictureOfVideo;
use crate::theme::{design_width, u};
use crate::ui::{History, does};
use crate::viewer::loop_hint;
use deck_core::flume;
use deck_media::Turn;
use deck_recorder::takes::{
    About, Edit, EditedVideo, FILE, Halt, PictureAsk, ProblemWith, StageRect, Take, TrackView,
    gif_size,
};
use deck_recorder::{CanvasSize, FrameRate};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::*;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

/// What the viewer puts before and after the controls of the player, in their row. It is told whether there is a video,
/// as it cannot ask the player meanwhile.
pub type Around = Rc<dyn Fn(bool, &mut Window, &mut App) -> [Vec<AnyElement>; 2]>;

/// How pictures are turned, for the thread that they come from.
type SharedTurn = Arc<AtomicU8>;

/// The file that is played.
pub(super) struct FileInPlayer {
    pub file: PathBuf,
    /// What it says about itself, once it was read.
    pub about: About,
    turn: Turn,
    pub shared_turn: SharedTurn,
    /// Whether it begins anew at its end.
    is_looping: bool,
    around: Around,
    /// The changes to begin with once it is read, and what was changed before them.
    edits_soon: Option<(Edit, Option<Edit>)>,
}

impl FileInPlayer {
    pub fn name(&self) -> String {
        let name = self.file.file_name().unwrap_or(self.file.as_os_str());
        name.to_string_lossy().into_owned()
    }
}

/// One of several sounds of a film, such as a language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SoundOfFile {
    pub title: String,
    pub is_on: bool,
}

fn quarters(turn: Turn) -> u8 {
    (0..4)
        .find(|it| Turn::quarters((*it).into()) == turn)
        .unwrap_or(0)
}

pub(super) fn turn_of(shared: &SharedTurn) -> Turn {
    Turn::quarters(shared.load(Ordering::Acquire).into())
}

/// A turned copy, or the same one.
pub(super) fn turned(picture: &Arc<RenderImage>, turn: Turn) -> Arc<RenderImage> {
    use image::imageops::{rotate90, rotate180, rotate270};
    let quarters = quarters(turn);
    // Every picture of every video comes here, and nearly none is turned.
    if quarters == 0 {
        return picture.clone();
    }
    let size = picture.size(0).map(|side| side.0 as u32);
    let pixels = picture.as_bytes(0).unwrap_or_default().to_vec();
    // The order of the colors does not matter for this.
    let Some(pixels) = image::RgbaImage::from_raw(size.width, size.height, pixels) else {
        return picture.clone();
    };
    let turned = match quarters {
        1 => rotate90(&pixels),
        2 => rotate180(&pixels),
        _ => rotate270(&pixels),
    };
    Arc::new(RenderImage::new(vec![image::Frame::new(turned)]))
}

/// The name of a language by its three letters. Films have those of a list with other ones for some languages than
/// that of Tesseract.
fn language(code: &str) -> &str {
    let known = match code {
        "alb" => "sqi",
        "arm" => "hye",
        "baq" => "eus",
        "bur" => "mya",
        "cze" => "ces",
        "dut" => "nld",
        "fre" => "fra",
        "geo" => "kat",
        "ger" => "deu",
        "gre" => "ell",
        "ice" => "isl",
        "mac" => "mkd",
        "may" => "msa",
        "per" => "fas",
        "rum" => "ron",
        "slo" => "slk",
        "tib" => "bod",
        "wel" => "cym",
        "chi" | "zho" => return "Chinese",
        code => code,
    };
    deck_vision::language::Language::of_tesseract(known).map_or(code, |it| it.name)
}

/// What the keys do in a file. Those for several videos and for editing do nothing.
pub(crate) fn press_for_file(keystroke: &Keystroke) -> Option<Press> {
    pressed(keystroke, When::Watching).filter(|press| {
        matches!(
            press,
            Press::Play | Press::Skip(_) | Press::Step(_) | Press::Start | Press::End | Press::Mute
        )
    })
}

impl RecordingPlayer {
    /// Plays a file as soon as it is read. `focus` is where the keys are that work while it plays.
    pub fn of_file(
        services: Services,
        file: PathBuf,
        (turn, is_looping): (Turn, bool),
        focus: FocusHandle,
        around: Around,
        cx: &mut Context<Self>,
    ) -> Self {
        let playing = Playing::File(Box::new(FileInPlayer {
            file,
            about: About::default(),
            turn,
            shared_turn: Arc::new(AtomicU8::new(quarters(turn))),
            is_looping,
            around,
            edits_soon: None,
        }));
        let mut this = Self::open_it(services, playing, focus, cx);
        this.plays_soon = true;
        this
    }

    fn file(&self) -> Option<&FileInPlayer> {
        match &self.playing {
            Playing::File(file) => Some(file),
            Playing::Recording(_) => None,
        }
    }

    pub(super) fn load_file(&mut self, cx: &mut Context<Self>) {
        let Some(file) = self.file().map(|playing| playing.file.clone()) else {
            return;
        };
        let playback = self.services.playback.clone();
        let halt = Halt::default();
        let (reading, ended) = flume::bounded::<()>(1);
        let stop = halt.clone();
        let loading = cx.background_spawn(async move {
            let _reading = reading;
            playback.load_file(&file, &stop)
        });
        let task = cx.spawn(async move |this, cx| {
            let slow = cx.spawn({
                let this = this.clone();
                async move |cx| {
                    cx.background_executor().timer(PATIENCE).await;
                    // Fails when the player is gone, as below.
                    let _ = this.update(cx, |this: &mut Self, cx| {
                        if matches!(this.status, Status::Opening { .. }) {
                            this.status = Status::Opening { is_slow: true };
                            cx.notify();
                        }
                    });
                }
            });
            let loaded = loading.await;
            drop(slow);
            let _ = this.update(cx, |this, cx| this.loaded(loaded, cx));
        });
        self.loading = Some(Loading {
            halt,
            ended,
            _task: task,
        });
    }

    // For the viewer

    /// The part with the video.
    pub fn stage_view(&self) -> AnyElement {
        self.stage.clone().into_any_element()
    }

    /// The part with the time and the buttons.
    pub fn transport_view(&self) -> AnyElement {
        self.transport.clone().into_any_element()
    }

    /// Whether there is something to see or to hear, so that nobody has to wait any more.
    pub fn has_begun(&self) -> bool {
        self.status == Status::Ready && (self.is_only_sound() || !self.pictures.is_empty())
    }

    /// Whether it has no video. False as long as that is not known.
    pub fn is_only_sound(&self) -> bool {
        self.take.as_ref().is_some_and(|take| take.tiles.is_empty())
    }

    /// What it says about itself.
    pub fn about(&self) -> &About {
        const NOTHING: &About = &About {
            title: None,
            artist: None,
            album: None,
            sounds: Vec::new(),
            is_hdr: false,
            has_cover: false,
            has_subtitles: false,
            has_chapters: false,
            is_rough: false,
            is_gif: false,
            is_see_through: false,
        };
        self.file().map_or(NOTHING, |playing| &playing.about)
    }

    /// Whether it is a GIF, which has less to change than a video.
    pub fn is_gif(&self) -> bool {
        self.about().is_gif
    }

    /// The size that a GIF gets with the changes. `None` for everything else, and as long as it is not known.
    pub fn new_gif_size(&self) -> Option<CanvasSize> {
        let part = self.take.as_ref()?.tiles.first()?.parts.first()?;
        let picture = part.picture.filter(|_| self.is_gif())?;
        Some(gif_size(&self.edit, picture))
    }

    /// Why nothing of the video is seen, although the file was read.
    pub fn why_no_picture(&self) -> Option<String> {
        let tile = self.take.as_ref()?.tiles.first()?;
        let why = self.problem_with(&ProblemWith::Tile(tile.id.clone()));
        why.filter(|_| self.pictures.is_empty())
    }

    /// What is wrong or worth knowing while it plays.
    pub fn remarks(&self) -> Vec<String> {
        let mut remarks = Vec::new();
        let Some(take) = &self.take else {
            return remarks;
        };
        let sounds = take
            .sounds
            .iter()
            .map(|it| ProblemWith::Sound(it.id.clone()));
        if sounds
            .into_iter()
            .any(|with| self.problem_with(&with).is_some())
        {
            remarks.push("Its sound cannot be played.".to_owned());
        }
        remarks.extend(self.problem_with(&ProblemWith::Output));
        if !take.is_complete {
            remarks.push("This file is damaged or was cut off.".to_owned());
        }
        if self.about().is_hdr {
            remarks.push("HDR video. Colours may look pale.".to_owned());
        }
        remarks
    }

    /// The take with "German" in place of "ger" where that is all that a sound of a file is called.
    pub(super) fn with_languages(&self, mut take: Take) -> Take {
        for (sound, about) in take.sounds.iter_mut().zip(&self.about().sounds) {
            if let (None, Some(code)) = (&about.title, &about.language)
                && sound.label == *code
            {
                sound.label = language(code).to_owned();
            }
        }
        take
    }

    /// The width that there is for it, in design pixels. The viewer has no list of pages beside it.
    pub(super) fn width(&self, window: &Window) -> f32 {
        match self.file() {
            Some(_) => design_width(window),
            None => main_width(window),
        }
    }

    /// Its sounds, if there is something to choose.
    pub fn sounds_of_file(&self) -> Vec<SoundOfFile> {
        let sounds = self.take.iter().flat_map(|take| &take.sounds);
        let sounds = sounds.zip(&self.about().sounds).enumerate();
        let sounds = sounds.map(|(n, (sound, about))| {
            let language = about.language.as_deref().map(language);
            SoundOfFile {
                title: match (language, &about.title) {
                    (Some(language), Some(title)) if title != language => {
                        format!("{language}, {title}")
                    }
                    (Some(language), _) => language.to_owned(),
                    (None, Some(title)) => title.clone(),
                    (None, None) => format!("Sound {}", n + 1),
                },
                is_on: self.view.is_shown(&sound.id, sound.is_on),
            }
        });
        let sounds: Vec<_> = sounds.collect();
        if sounds.len() > 1 { sounds } else { Vec::new() }
    }

    /// Plays this one of its sounds, and no other.
    pub fn choose_sound(&mut self, at: usize, cx: &mut Context<Self>) {
        let Some(take) = self.take.clone() else {
            return;
        };
        for (n, sound) in take.sounds.iter().enumerate() {
            let is_shown = n == at;
            let track = TrackView {
                is_shown: (is_shown != sound.is_on).then_some(is_shown),
                ..TrackView::default()
            };
            self.view.tracks.insert(sound.id.clone(), track);
        }
        self.tell();
        cx.notify();
    }

    pub fn is_looping(&self) -> bool {
        self.file().is_some_and(|playing| playing.is_looping)
    }

    pub fn set_looping(&mut self, is_looping: bool, cx: &mut Context<Self>) {
        if let Playing::File(playing) = &mut self.playing {
            playing.is_looping = is_looping;
            cx.notify();
        }
    }

    pub fn is_muted(&self) -> bool {
        self.settings.is_muted
    }

    /// Plays from the start if it has just come to its end and should go on. The user stops it as well, but knows of
    /// that before the player does.
    pub(super) fn begin_anew(&mut self, was_playing: bool) {
        /// The last frame of a sound may lie a little before the end.
        const NEARLY: Duration = Duration::from_millis(1);
        let has_ended = was_playing
            && !self.state.is_playing
            && self.state.position + NEARLY >= self.kept().end;
        if has_ended
            && self.is_looping()
            && let Some(player) = self.player()
        {
            player.play();
            self.state.is_playing = true;
        }
    }

    // Editing

    /// Begins to change the file, with these changes. `before` is what one step back brings, if that is something else.
    pub fn edit_file(&mut self, edit: Edit, before: Option<Edit>, cx: &mut Context<Self>) {
        if let Playing::File(playing) = &mut self.playing {
            playing.edits_soon = Some((edit, before));
        }
        if self.status == Status::Ready {
            self.edit_loaded(cx);
        }
    }

    /// Does that once the file is read.
    pub(super) fn edit_loaded(&mut self, cx: &mut Context<Self>) {
        let Playing::File(playing) = &mut self.playing else {
            return;
        };
        let Some((edit, before)) = playing.edits_soon.take() else {
            return;
        };
        let mut history = History::default();
        if let Some(before) = before {
            history.record(before, "", Instant::now());
        }
        self.edit = edit;
        self.set_up_editing(history, cx);
        self.fill_timeline(cx);
        self.tell_edit();
        self.changed(cx);
    }

    /// Plays all of it again, as it is in the file.
    pub fn stop_editing_file(&mut self, cx: &mut Context<Self>) {
        self.editing = None;
        self.edit = Edit::default();
        self.is_locked = false;
        self.tell_edit();
        self.changed(cx);
    }

    /// Whether nothing can be changed now, as the file is being replaced.
    pub fn lock(&mut self, is_locked: bool, cx: &mut Context<Self>) {
        self.is_locked = is_locked;
        self.follow_lock(cx);
        cx.notify();
    }

    /// Whether there is something to undo, and to do again.
    pub fn can_undo(&self) -> (bool, bool) {
        let history = self.editing.as_ref().map(|editing| &editing.history);
        let can = |can: fn(&History<Edit>) -> bool| !self.is_locked && history.is_some_and(can);
        (can(History::can_undo), can(History::can_redo))
    }

    /// Turns the video by so many quarters in what is saved.
    pub fn turn_file(&mut self, quarters: i32, cx: &mut Context<Self>) {
        self.turn_video(FILE, quarters, cx);
    }

    /// Lets left and right change places in what is saved.
    pub fn flip_file(&mut self, cx: &mut Context<Self>) {
        self.flip_video(FILE, cx);
    }

    /// Shows the controls for the crop.
    pub fn show_crop(&mut self, cx: &mut Context<Self>) {
        self.choose_target(Target::Video(0), cx);
        if let Some(effects) = self.effects_mut() {
            effects.wants_crop = true;
        }
        self.open_tab(Tab::Effects, cx);
    }

    /// Opens the file again if it was closed for somebody who wanted to replace it.
    pub fn open_again(&mut self, cx: &mut Context<Self>) {
        let is_closed = self.player().is_none_or(|it| it.ended().is_disconnected());
        if is_closed {
            self.reopen(self.position, cx);
        }
    }

    /// Whether something is typed, so that keys without Ctrl are for that.
    pub fn is_typed_in(&self, window: &Window, cx: &App) -> bool {
        self.is_in_fields(window, cx)
    }

    /// How long it is with the changes.
    pub fn new_length(&self) -> Duration {
        let kept = self.kept();
        kept.end - kept.start
    }

    /// What is changed, in lists and with controls.
    pub fn panel_view(&self) -> Option<AnyElement> {
        self.tracks_view()
    }

    /// Stands still while nobody can see it. True if it played.
    pub fn pause(&mut self, cx: &mut Context<Self>) -> bool {
        let is_playing = self.is_playing();
        if is_playing {
            self.toggle_play(cx);
        }
        is_playing
    }

    /// Shows it turned like this from now on.
    pub fn set_turn(&mut self, turn: Turn, cx: &mut Context<Self>) {
        let Playing::File(playing) = &mut self.playing else {
            return;
        };
        let by = playing.turn.until(turn);
        playing.turn = turn;
        playing.shared_turn.store(quarters(turn), Ordering::Release);
        for picture in self.pictures.values_mut() {
            *picture = turned(picture, by);
        }
        cx.notify();
    }

    /// A picture that came turned like this, as it should be by now.
    pub(super) fn as_turned_now(&self, picture: Arc<RenderImage>, turn: Turn) -> Arc<RenderImage> {
        match self.file().map(|playing| turn.until(playing.turn)) {
            Some(by) if by != Turn::NONE => turned(&picture, by),
            _ => picture,
        }
    }

    /// A size with its sides changed if the video lies on its side.
    pub(super) fn turned_size(&self, (width, height): (u32, u32)) -> (u32, u32) {
        let turn = self.file().map_or(Turn::NONE, |playing| playing.turn);
        match quarters(turn) % 2 {
            0 => (width, height),
            _ => (height, width),
        }
    }

    /// What reads the picture that is shown now in full size, and how it is turned.
    pub fn whole_picture(&self) -> Option<PictureOfVideo> {
        let (take, media) = (self.take.as_ref()?, self.media.as_ref()?);
        let part = take.tiles.first()?.parts.first()?;
        let picture = part.picture?;
        let rate = take.picture_rate().unwrap_or(FrameRate::FPS_30);
        // Its last picture ends where the file does.
        let last = rate.index_at(self.kept().end).saturating_sub(1);
        let index = rate.index_at(self.position).min(last);
        // The format that comes out of ffmpeg has one color for two pixels.
        let even = |side: u32| side.next_multiple_of(2);
        let ask = PictureAsk {
            file: part.file.clone(),
            file_start: part.file_start,
            origin: part.origin,
            at: rate.time_of(index),
            rate,
            size: match self.is_editing() {
                true => EditedVideo { id: FILE, picture }.whole(),
                false => CanvasSize::new(even(picture.width), even(picture.height)),
            },
            use_hardware: false,
        };
        Some(PictureOfVideo {
            media: media.clone(),
            ask,
            turn: self.file()?.turn,
            edit: (self.is_editing()).then(|| (self.edit.clone(), picture, take.length)),
        })
    }

    // Drawing

    /// The video of the file, without anything over it. A click is for the viewer.
    pub(super) fn render_film(&self, tile: usize, rect: StageRect) -> AnyElement {
        let picture = self.pictures.get(&tile).cloned();
        div()
            .id("film")
            .role(Role::Image)
            .aria_label(self.title())
            .test_support()
            .absolute()
            .left(u(rect.x))
            .top(u(rect.y))
            .w(u(rect.width))
            .h(u(rect.height))
            .children(picture.map(|picture| img(picture).size_full().object_fit(ObjectFit::Fill)))
            .into_any_element()
    }

    /// What the viewer has around the controls.
    pub(super) fn around(&self, window: &mut Window, cx: &mut App) -> Option<[Vec<AnyElement>; 2]> {
        let around = self.file()?.around.clone();
        Some(around(!self.is_only_sound(), window, cx))
    }

    /// The choice of a sound, and whether it begins anew at its end.
    pub(super) fn render_file_choices(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(playing) = self.file() else {
            return Vec::new();
        };
        let mut choices = Vec::new();
        let sounds = self.sounds_of_file();
        if !sounds.is_empty() {
            let on = sounds.iter().find(|sound| sound.is_on);
            let on = on.map_or_else(|| "None".to_owned(), |sound| sound.title.clone());
            let player = cx.entity();
            let choose = Button::new("sound-of-file")
                .ghost()
                .small()
                .child(div().max_w(u(100.0)).truncate().child(on.clone()))
                .dropdown_caret(true)
                .accessibility_label(format!("Sound: {on}"))
                .tooltip("Sound")
                .dropdown_menu_with_anchor(Anchor::BottomRight, move |menu, _, _| {
                    let sounds = sounds.iter().cloned().enumerate();
                    sounds.fold(menu, |menu, (at, sound)| {
                        let item = PopupMenuItem::new(sound.title).checked(sound.is_on);
                        menu.item(does(&player, item, move |player, window, cx| {
                            player.choose_sound(at, cx);
                            player.focus.focus(window, cx);
                        }))
                    })
                });
            choices.push(choose.into_any_element());
        }
        let (title, is_looping) = ("Loop", playing.is_looping);
        let button = toggle_button("loop", "repeat", title, (is_looping, true), cx)
            .tooltip(loop_hint(cx))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if !event.is_keyboard() {
                    this.focus.focus(window, cx);
                }
                this.set_looping(!is_looping, cx);
            }));
        choices.push(button.into_any_element());
        choices
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn only_keys_for_one_file_work() {
        let press = |key| press_for_file(&Keystroke::parse(key).unwrap());
        assert_eq!(press("space"), Some(Press::Play));
        assert_eq!(press("shift-left"), Some(Press::Skip(-1)));
        assert_eq!(press("home"), Some(Press::Start));
        for key in ["1", "0", "e", "f", "escape", "n", "i"] {
            assert_eq!(press(key), None, "{key}");
        }
    }

    #[test]
    fn a_picture_is_turned_with_its_sides() {
        let pixels =
            image::RgbaImage::from_fn(3, 2, |x, y| image::Rgba([x as u8, y as u8, 0, 255]));
        let picture = Arc::new(RenderImage::new(vec![image::Frame::new(pixels)]));
        let first = |picture: &Arc<RenderImage>| picture.as_bytes(0).unwrap()[..2].to_vec();
        let right = turned(&picture, Turn::quarters(1));
        assert_eq!(right.size(0).map(|side| side.0), size(2, 3));
        assert_eq!(first(&right), [0, 1]);
        assert_eq!(first(&turned(&picture, Turn::quarters(2))), [2, 1]);
        assert_eq!(first(&turned(&picture, Turn::quarters(-1))), [2, 0]);
        assert!(Arc::ptr_eq(&picture, &turned(&picture, Turn::NONE)));
    }

    #[test]
    fn languages_have_names() {
        assert_eq!(language("ger"), "German");
        assert_eq!(language("deu"), "German");
        assert_eq!(language("eng"), "English");
        assert_eq!(language("qaa"), "qaa");
        for code in [
            "alb", "arm", "baq", "bur", "cze", "dut", "fre", "geo", "gre", "ice", "mac",
        ] {
            assert_ne!(language(code), code);
        }
        for code in ["may", "per", "rum", "slo", "tib", "wel", "chi"] {
            assert_ne!(language(code), code);
        }
    }
}
