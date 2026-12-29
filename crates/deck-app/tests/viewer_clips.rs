//! Editing videos, sounds and GIFs in the viewer, with files, a trash and stand-ins for ffmpeg of the test.

#[path = "support/editor.rs"]
mod editor;
#[path = "support/menu.rs"]
mod menu;
#[path = "support/viewer.rs"]
mod support;

use deck_media::FileEdit;
use deck_recorder::FrameRate;
use deck_recorder::takes::fake::FakeFile;
use deck_recorder::takes::{About, Edit, FILE, PictureInfo, WriteAsk};
use gpui_kit::test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{App, MouseButton, TestAppContext};
use menu::Menus;
use rizzy_deck::mod_key;
use rizzy_deck::viewer::ViewerView;
use std::path::{Path, PathBuf};
use std::time::Duration;
use support::*;

fn film() -> FakeFile {
    FakeFile {
        sounds: 2,
        ..FakeFile::video(640, 360)
    }
}

impl Stage<'_> {
    /// Opens a film or a song and begins to edit it.
    fn clip_editor(&mut self, file: &Path) -> Viewer {
        self.app.writer.keep_start();
        let viewer = self.open(&[file.to_owned()]);
        let room = gpui_kit::size(gpui_kit::px(1000.0), gpui_kit::px(900.0));
        self.cx.simulate_window_resize(viewer.1, room);
        self.player(&viewer);
        self.until_known(&viewer);
        self.edit(&viewer);
        self.until_loaded(&viewer);
        viewer
    }

    fn until_loaded(&mut self, viewer: &Viewer) {
        let player = self.player(viewer);
        self.until_player("the timeline", &player, |player| {
            player.is_editing() && player.has_begun()
        });
        self.act(viewer.1, |_, _| {});
    }

    fn clip(&mut self, viewer: &Viewer) -> Edit {
        let edit = (viewer.0).read_with(self.cx, |view, _| view.clip_edit().cloned());
        edit.expect("a video or a sound is edited")
    }

    /// Goes to this second.
    fn go_to(&mut self, viewer: &Viewer, second: u64) {
        let player = self.player(viewer);
        self.press(viewer, "home");
        self.until_player("the start", &player, |it| it.position().is_zero());
        for step in 1..=second {
            self.press(viewer, "shift-right");
            let at = Duration::from_secs(step);
            self.until_player("the way there", &player, |it| it.position() == at);
        }
    }

    /// Cuts off everything but these seconds.
    fn trim(&mut self, viewer: &Viewer, start: u64, end: u64) {
        self.go_to(viewer, end);
        self.press(viewer, "o");
        self.go_to(viewer, start);
        self.press(viewer, "i");
    }

    fn asked(&self) -> Vec<WriteAsk> {
        let asked = self.app.writer.asked().into_iter();
        asked.map(|(ask, _)| ask).collect()
    }

    /// The application can read what will be saved there.
    fn expect(&self, name: &str, about: FakeFile) -> PathBuf {
        let file = self.path(name);
        self.app.media.add(file.clone(), about);
        file
    }
}

#[gpui_kit::test]
fn a_trimmed_film_is_saved_as_one_file_and_edited_again(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let file = stage.media("film.mkv", film());
    stage.expect("film v2.mkv", film());
    let before = std::fs::read(&file).unwrap();
    let viewer = stage.clip_editor(&file);
    assert_eq!(stage.says(&viewer, "save-version").unwrap(), "Save as v2");
    assert!(!stage.is_on(&viewer, "save-version"), "nothing is changed");
    stage.trim(&viewer, 2, 6);
    let edit = stage.clip(&viewer);
    assert_eq!(edit.start_ms, 2000);
    let end = edit.end_ms.unwrap();
    // After the picture that is seen.
    assert!((6000..6020).contains(&end), "{end}");
    let length = stage.says(&viewer, "edited-size").unwrap();
    assert!(length.starts_with("0:04.0"), "{length}");
    stage.press(&viewer, mod_key!("s"));
    stage.until_said(&viewer, "Saved “film v2.mkv”");
    assert_eq!(stage.names(), ["film v2.mkv", "film.mkv"]);
    assert_eq!(std::fs::read(&file).unwrap(), before);
    let asked = stage.asked();
    let [ask] = &asked[..] else {
        panic!("{asked:?}");
    };
    assert_eq!((ask.sounds.len(), &*ask.edit), (2, &edit));
    let doc = stage.doc("film.mkv").unwrap();
    assert_eq!((doc.next_version, doc.base), (3, Some(2)));
    assert_eq!(doc.versions[0].edit, Some(FileEdit::Timed(edit.clone())));
    assert_eq!(stage.says(&viewer, "save-version").unwrap(), "Save as v3");
    assert!(!stage.is_on(&viewer, "save-version"));

    // Back at the version, whose changes go on from the original.
    stage.press(&viewer, "escape");
    stage.until_named(&viewer, "film v2.mkv");
    stage.until_titled(&viewer, "film v2.mkv – a version of film.mkv");
    stage.player(&viewer);
    stage.edit(&viewer);
    stage.until_loaded(&viewer);
    assert_eq!(stage.clip(&viewer), edit);
    let played = stage.app.media.clone();
    assert!(played.asked().len() > 2);
    stage.press(&viewer, "x");
    assert_eq!(stage.clip(&viewer), Edit::default());
    stage.press(&viewer, "escape");
    stage.until_named(&viewer, "film v2.mkv");
    assert!(stage.app.trash.contents().is_empty());
}

#[gpui_kit::test]
fn what_is_not_saved_is_there_again(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let file = stage.media("film.mkv", film());
    let viewer = stage.clip_editor(&file);
    // Turned for the eye before, it would be the first change.
    stage.press(&viewer, "]");
    let turned = stage.clip(&viewer);
    assert_eq!(turned.track(FILE).turn, 1);
    stage.press(&viewer, "escape");
    stage.until_titled(&viewer, "film.mkv – Edited, not saved");
    let player = stage.player(&viewer);
    assert!(player.read_with(stage.cx, |player, _| player.edit().is_empty()));
    stage.edit(&viewer);
    stage.until_loaded(&viewer);
    assert_eq!(stage.clip(&viewer), turned);
    // Closed at once after a change.
    stage.go_to(&viewer, 3);
    stage.press(&viewer, "i");
    let edit = stage.clip(&viewer);
    stage.press(&viewer, mod_key!("w"));
    let edits = stage.app.services.edits.clone();
    stage.until("the draft", |_| {
        let doc = edits.store().get(&file).unwrap();
        doc.and_then(|doc| doc.draft) == Some(FileEdit::Timed(edit.clone()))
    });
    assert_eq!(stage.names(), ["film.mkv"]);
}

#[gpui_kit::test]
fn how_a_film_was_turned_to_look_at_it_is_the_first_change(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let file = stage.media("film.mkv", film());
    let viewer = stage.open(&[file]);
    stage.player(&viewer);
    stage.until_known(&viewer);
    stage.press(&viewer, "[");
    stage.edit(&viewer);
    stage.until_loaded(&viewer);
    assert_eq!(stage.clip(&viewer).track(FILE).turn, 3);
    stage.press(&viewer, mod_key!("z"));
    assert_eq!(stage.clip(&viewer), Edit::default());
}

#[gpui_kit::test]
fn nothing_happens_to_the_file_while_it_is_edited(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let file = stage.media("a.mkv", film());
    stage.media("b.mkv", film());
    let viewer = stage.clip_editor(&file);
    for key in ["delete", "backspace", "f2", "pagedown", "pageup", "1", "0"] {
        stage.press(&viewer, key);
    }
    stage.press(&viewer, mod_key!("z"));
    assert_eq!(stage.clip(&viewer), Edit::default());
    // With a text that is chosen, Delete is about that, and then about nothing again.
    stage.press(&viewer, "t");
    assert_eq!(stage.clip(&viewer).texts.len(), 1);
    let player = stage.player(&viewer);
    stage.act(viewer.1, |window, cx| {
        let focus = player.read(cx).focus_handle();
        focus.focus(window, cx);
    });
    stage.press(&viewer, mod_key!("d"));
    assert_eq!(stage.clip(&viewer).texts.len(), 2);
    stage.press(&viewer, "delete");
    stage.press(&viewer, "delete");
    stage.press(&viewer, "delete");
    assert_eq!(stage.clip(&viewer).texts.len(), 1);
    assert!(!stage.has_dialog(&viewer));
    assert_eq!(stage.at(&viewer).0, "a.mkv");
    assert_eq!(stage.names(), ["a.mkv", "b.mkv"]);
    assert!(stage.app.trash.contents().is_empty());
}

#[gpui_kit::test]
fn a_film_is_replaced_after_a_word_about_what_it_loses(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let with_words = FakeFile {
        about: About {
            has_subtitles: true,
            has_chapters: true,
            ..About::default()
        },
        ..film()
    };
    let file = stage.media("film.mkv", with_words);
    let before = std::fs::read(&file).unwrap();
    let viewer = stage.clip_editor(&file);
    let advice = stage.says(&viewer, "clip-advice").unwrap();
    assert_eq!(advice, "The new file has no subtitles or chapters.");
    stage.trim(&viewer, 1, 5);
    let edit = stage.clip(&viewer);
    let menus = Menus(viewer.1);
    menus.take(stage.cx, "stage", "Replace “film.mkv”");
    stage.until_asked(&viewer, "ok");
    assert!(stage.asked().is_empty());
    stage.click(&viewer, "ok");
    stage.until_said(
        &viewer,
        "Replaced “film.mkv”. The old file is in the trash.",
    );
    assert!(!viewer.0.read_with(stage.cx, |view, _| view.is_editing()));
    assert_eq!(stage.names(), ["film.mkv"]);
    assert_ne!(std::fs::read(&file).unwrap(), before);
    assert_eq!(stage.app.trash.contents(), std::slice::from_ref(&before));
    stage.player(&viewer);
    stage.press(&viewer, mod_key!("z"));
    stage.until_said(&viewer, "The old “film.mkv” is back");
    assert_eq!(std::fs::read(&file).unwrap(), before);
    stage.until_titled(&viewer, "not saved");
    stage.player(&viewer);
    stage.edit(&viewer);
    stage.until_loaded(&viewer);
    assert_eq!(stage.clip(&viewer), edit);
}

#[gpui_kit::test]
fn what_was_made_is_not_made_twice(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let file = stage.media("song.mp3", FakeFile::sound());
    let before = std::fs::read(&file).unwrap();
    stage.app.trash.set_missing(true);
    let viewer = stage.clip_editor(&file);
    stage.trim(&viewer, 1, 5);
    let menus = Menus(viewer.1);
    menus.take(stage.cx, "stage", "Replace “song.mp3”");
    stage.until_asked(&viewer, "ok");
    assert_eq!(std::fs::read(&file).unwrap(), before);
    assert_eq!(stage.asked().len(), 1);
    // It is still played, and can be changed.
    let player = stage.player(&viewer);
    stage.until_player("the song", &player, |player| player.has_begun());
    stage.click(&viewer, "ok");
    stage.until_said(&viewer, "Replaced “song.mp3”.");
    assert_eq!(stage.asked().len(), 1, "it took a while the first time");
    assert_ne!(std::fs::read(&file).unwrap(), before);
    assert_eq!(stage.says(&viewer, "viewer-undo"), None);
    assert_eq!(stage.names(), ["song.mp3"]);
}

#[gpui_kit::test]
fn a_save_is_given_up_and_leaves_nothing(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let file = stage.media("film.mkv", film());
    let viewer = stage.clip_editor(&file);
    stage.trim(&viewer, 1, 5);
    let edit = stage.clip(&viewer);
    stage.app.writer.take_time(Duration::from_secs(60));
    stage.press(&viewer, mod_key!("s"));
    let mut words = String::new();
    for _ in 0..500 {
        words = stage.says(&viewer, "save-version").unwrap();
        if words.contains('%') && !words.contains("0 %") {
            break;
        }
        stage.wait(SECOND / 100);
        std::thread::sleep(SECOND / 100);
    }
    assert_eq!(words, "Saving 50 %");
    // Meanwhile it can be changed, but not saved.
    assert!(!stage.is_on(&viewer, "save-version"));
    stage.click(&viewer, "stop-saving");
    stage.until_said(&viewer, "Nothing was saved");
    assert_eq!(stage.names(), ["film.mkv"]);
    assert_eq!(stage.clip(&viewer), edit);
    assert!(stage.is_on(&viewer, "save-version"));
    assert_eq!(stage.says(&viewer, "stop-saving"), None);
}

#[gpui_kit::test]
fn a_save_goes_on_when_the_window_is_closed(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let file = stage.media("film.mkv", film());
    let viewer = stage.clip_editor(&file);
    stage.trim(&viewer, 1, 5);
    stage.app.writer.take_time(SECOND / 5);
    stage.press(&viewer, mod_key!("s"));
    stage.press(&viewer, mod_key!("w"));
    let folder = stage.path("");
    stage.until("the version", |_| folder.join("film v2.mkv").exists());
    assert_eq!(stage.names(), ["film v2.mkv", "film.mkv"]);
}

#[gpui_kit::test]
fn a_copy_gets_another_format_and_says_what_is_lost(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let file = stage.media("film.webm", film());
    let viewer = stage.clip_editor(&file);
    let advice = stage.says(&viewer, "clip-advice").unwrap();
    assert_eq!(advice, "WEBM can't be written. Versions are MKV.");
    stage.trim(&viewer, 1, 5);
    let menus = Menus(viewer.1);
    menus.right_click(stage.cx, "stage");
    let offers = menus.items(stage.cx);
    assert!(offers.contains(&"Replace “film.webm”".to_owned()));
    stage.press(&viewer, "escape");
    stage.press(&viewer, mod_key!("shift-s"));
    stage.until_asked(&viewer, "save-format");
    let advice = stage.says(&viewer, "save-advice").unwrap();
    assert_eq!(advice, "Where it was filmed is removed.");
    stage.act(viewer.1, |window, cx| {
        let at = window.find_by_label("MP4").bounds().center();
        window.pointer_move(at, None, cx);
        window.pointer_down(at, MouseButton::Left, cx);
        window.pointer_up(at, MouseButton::Left, cx);
    });
    stage.click(&viewer, "ok");
    stage.until("the dialog", |cx| cx.did_prompt_for_new_path());
    let copy = stage.path("copy");
    stage.cx.simulate_new_path_selection(|_| Some(copy));
    stage.until_said(&viewer, "Saved “copy.mp4”");
    assert_eq!(stage.names(), ["copy.mp4", "film.webm"]);
    let asked = stage.asked();
    let [ask] = &asked[..] else {
        panic!("{asked:?}");
    };
    assert!(ask.foreign.is_for_others && ask.foreign.is_converted);
    // It is still edited, and nothing about the copy is kept.
    assert!(viewer.0.read_with(stage.cx, |view, _| view.is_editing()));
    stage.press(&viewer, mod_key!("s"));
    stage.until_said(
        &viewer,
        "WEBM can't be written. Saved as MKV: “film v2.mkv”.",
    );
}

#[gpui_kit::test]
fn a_song_has_controls_for_sounds_only(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let song = FakeFile {
        about: About {
            title: Some("Song".into()),
            has_cover: true,
            ..About::default()
        },
        ..FakeFile::sound()
    };
    let file = stage.media("song.mp3", song);
    let viewer = stage.clip_editor(&file);
    assert_eq!(stage.says(&viewer, "clip-advice"), None);
    let menus = Menus(viewer.1);
    menus.right_click(stage.cx, "stage");
    let offers = menus.items(stage.cx);
    for not in ["Add Text", "Crop", "Turn Left", "Copy"] {
        assert!(!offers.contains(&not.to_owned()), "{not}");
    }
    for there in [
        "Start Here",
        "End Here",
        "Undo",
        "Save as v2",
        "Back to the File",
    ] {
        assert!(offers.contains(&there.to_owned()), "{there}: {offers:?}");
    }
    stage.press(&viewer, "escape");
    // Neither the only sound of a song nor its text can be there or not.
    stage.act(viewer.1, |window, _| {
        assert!(window.try_find("add-text").is_none());
        assert!(window.try_find("include").is_none());
    });
}

#[gpui_kit::test]
fn a_damaged_film_is_only_copied(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let file = stage.media("film.mkv", film());
    stage.expect("film v2.mkv", film());
    let before = std::fs::read(&file).unwrap();
    let viewer = stage.clip_editor(&file);
    stage.trim(&viewer, 1, 5);
    stage.app.writer.find_damage_at(1);
    let menus = Menus(viewer.1);
    menus.take(stage.cx, "stage", "Replace “film.mkv”");
    stage.until_said(&viewer, "Not saved. The file is damaged");
    assert_eq!(std::fs::read(&file).unwrap(), before);
    stage.app.writer.find_damage_at(2);
    stage.press(&viewer, mod_key!("s"));
    stage.until_said(&viewer, "a part of it is missing");
    assert_eq!(stage.names(), ["film v2.mkv", "film.mkv"]);
}

#[gpui_kit::test]
fn the_picture_that_is_seen_is_saved_as_it_is_seen(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let file = stage.media("film.mkv", film());
    let viewer = stage.clip_editor(&file);
    // Turned, so it is high now.
    stage.press(&viewer, "]");
    Menus(viewer.1).take(stage.cx, "stage", "Save This Picture…");
    stage.until("the dialog", |cx| cx.did_prompt_for_new_path());
    let picture = stage.path("one");
    stage.cx.simulate_new_path_selection(|_| Some(picture));
    stage.until_said(&viewer, "Saved “one.png”");
    assert_eq!(stage.names(), ["film.mkv", "one.png"]);
    let saved = image::open(stage.path("one.png")).unwrap();
    assert!(saved.height() > saved.width());
}

/// A second of a sound that is not quite silent.
fn wav() -> Vec<u8> {
    let rate = 8000_u32;
    let mut wav = Vec::from(*b"RIFF");
    wav.extend((36 + rate * 2).to_le_bytes());
    wav.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    wav.extend(rate.to_le_bytes());
    wav.extend((rate * 2).to_le_bytes());
    wav.extend(b"\x02\0\x10\0data");
    wav.extend((rate * 2).to_le_bytes());
    wav.extend((0..rate).flat_map(|frame| ((frame % 40) as i16 * 50).to_le_bytes()));
    wav
}

#[gpui_kit::test]
fn a_sound_is_added_to_the_soundboard(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let file = stage.media("Horn.wav", FakeFile::sound());
    std::fs::write(&file, wav()).unwrap();
    let viewer = stage.open(&[file]);
    stage.player(&viewer);
    Menus(viewer.1).take(stage.cx, "stage", "Add to Soundboard");
    let pad = stage.app.services.soundboard.pad().unwrap();
    stage.until("the sound", |_| {
        pad.library(|library| library.sounds().any(|(_, sound)| sound.name == "Horn"))
    });
    // The file stays where it is.
    assert_eq!(stage.names(), ["Horn.wav"]);
}

/// What the player is told about a GIF with ten pictures per second.
fn moving(seconds: u64) -> FakeFile {
    let mut file = FakeFile::video(40, 30);
    file.picture = file.picture.map(|picture| PictureInfo {
        fps: FrameRate::new(10, 1),
        ..picture
    });
    file.end = Duration::from_secs(seconds);
    file.about = About {
        is_gif: true,
        is_see_through: true,
        ..About::default()
    };
    file
}

/// The sizes of the pictures of a GIF, the red of their first pixels, and how long they are seen.
fn pictures_of(file: &Path) -> Vec<((u32, u32), u8, u32)> {
    use image::AnimationDecoder as _;
    let data = std::io::BufReader::new(std::fs::File::open(file).unwrap());
    let frames = image::codecs::gif::GifDecoder::new(data).unwrap();
    let frames = frames.into_frames().map(Result::unwrap);
    let about = |frame: image::Frame| {
        let picture = frame.buffer();
        let red = picture.get_pixel(0, 0).0[0];
        let time = frame.delay().numer_denom_ms();
        (picture.dimensions(), red, time.0 / time.1)
    };
    frames.map(about).collect()
}

impl Stage<'_> {
    fn gif(&self, name: &str, times: &[u32]) -> PathBuf {
        let file = self.file(name, &gif(times));
        let seconds = times.iter().sum::<u32>() / 1000;
        self.app.media.add(file.clone(), moving(seconds.into()));
        file
    }

    fn gif_editor(&mut self, file: &Path) -> Viewer {
        let viewer = self.open(&[file.to_owned()]);
        let room = gpui_kit::size(gpui_kit::px(1000.0), gpui_kit::px(900.0));
        self.cx.simulate_window_resize(viewer.1, room);
        self.until_moving(&viewer);
        self.edit(&viewer);
        self.until_loaded(&viewer);
        viewer
    }

    /// The GIF is on the stage as a picture that moves.
    fn until_moving(&mut self, viewer: &Viewer) {
        self.until("a picture that moves", |cx| {
            let view = |view: &ViewerView, _: &App| view.playing().is_some() && !view.is_editing();
            viewer.0.read_with(cx, view)
        });
        self.until_known(viewer);
    }
}

#[gpui_kit::test]
fn a_gif_is_trimmed_turned_and_made_smaller(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let file = stage.gif("moves.gif", &[1000, 300, 1700, 1000]);
    let before = std::fs::read(&file).unwrap();
    let viewer = stage.gif_editor(&file);
    let advice = stage.says(&viewer, "clip-advice").unwrap();
    assert!(
        advice.contains("It stays transparent in the file."),
        "{advice}"
    );
    let menus = Menus(viewer.1);
    menus.right_click(stage.cx, "stage");
    let offers = menus.items(stage.cx);
    assert!(!offers.contains(&"Mute".to_owned()));
    for there in ["Start Here", "Add Text", "Crop", "Turn Left", "Save as v2"] {
        assert!(offers.contains(&there.to_owned()), "{there}: {offers:?}");
    }
    stage.press(&viewer, "escape");
    // It has no light, no fades and no sounds.
    stage.press(&viewer, "c");
    stage.act(viewer.1, |window, _| {
        assert!(window.try_find("value-size").is_some());
        for not in ["value-brightness", "value-blur", "value-fadein"] {
            assert!(window.try_find(not).is_none(), "{not}");
        }
    });
    // The number has the keyboard, until Escape.
    stage.press(&viewer, "escape");
    assert!(stage.clip(&viewer).is_empty());
    stage.go_to(&viewer, 1);
    stage.press(&viewer, "i");
    stage.press(&viewer, "]");
    let size = stage.says(&viewer, "edited-size").unwrap();
    assert_eq!(size, "0:03.00, 30 × 40");
    stage.press(&viewer, mod_key!("s"));
    stage.until_said(&viewer, "Saved “moves v2.gif”");
    let version = stage.path("moves v2.gif");
    let side = (30, 40);
    let wanted = [(side, 60, 300), (side, 120, 1700), (side, 180, 1000)];
    assert_eq!(pictures_of(&version), wanted);
    assert_eq!(std::fs::read(&file).unwrap(), before);
    assert!(stage.asked().is_empty(), "without ffmpeg");

    // It moves on the stage again, and the version is edited from the original.
    stage.app.media.add(version.clone(), moving(3));
    stage.press(&viewer, "escape");
    stage.until_named(&viewer, "moves v2.gif");
    stage.until_moving(&viewer);
    stage.edit(&viewer);
    stage.until_loaded(&viewer);
    let edit = stage.clip(&viewer);
    assert_eq!((edit.start_ms, edit.track(FILE).turn), (1000, 1));
    stage.press(&viewer, "x");
    let menus = Menus(viewer.1);
    menus.take(stage.cx, "stage", "Replace “moves v2.gif”");
    stage.until_moving(&viewer);
    assert_eq!(pictures_of(&version).len(), 4);
    assert_eq!(stage.app.trash.contents().len(), 1);
}

#[gpui_kit::test]
fn a_long_gif_is_better_a_film(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let short = stage.gif("short.gif", &[1000, 1000]);
    let viewer = stage.gif_editor(&short);
    assert_eq!(stage.says(&viewer, "long-gif"), None);
    let file = stage.gif("long.gif", &[8000, 8000, 8000]);
    let viewer = stage.gif_editor(&file);
    let words = stage.says(&viewer, "long-gif").unwrap();
    assert_eq!(
        words,
        "A GIF this long gets very large. MP4 is much smaller."
    );
    stage.click(&viewer, "use-mp4");
    stage.until_asked(&viewer, "save-format");
    let advice = stage.says(&viewer, "save-advice").unwrap();
    assert_eq!(advice, "What is transparent becomes white.");
    stage.click(&viewer, "ok");
    stage.until("the dialog", |cx| cx.did_prompt_for_new_path());
    let copy = stage.path("film");
    stage.cx.simulate_new_path_selection(|_| Some(copy));
    stage.until_said(&viewer, "Saved “film.mp4”");
    assert_eq!(stage.asked().len(), 1);
}

#[gpui_kit::test]
fn a_gif_that_the_player_cannot_have_is_still_seen(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let file = stage.gif("moves.gif", &[1000, 1000]);
    let broken = FakeFile {
        broken: Some("it has the wrong end".into()),
        ..moving(2)
    };
    stage.app.media.add(file.clone(), broken);
    let viewer = stage.open(&[file]);
    stage.until_moving(&viewer);
    stage.press(&viewer, "e");
    stage.until_said(&viewer, "The GIF can't be edited.");
    stage.until_moving(&viewer);
}
