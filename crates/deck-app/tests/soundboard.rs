//! The soundboard page, used as a person does, over services that touch no device.

#[path = "support/sound.rs"]
mod sound;

#[path = "support/menu.rs"]
mod menu;

use deck_audio::{ChannelConfig, MixId, MixerConfig, SPLIT_KEY, SoloScope, SourceConfig, TapPoint};
use deck_core::command::{CommandId, Invocation};
use deck_core::settings::SettingsStore;
use deck_dsp::{EffectConfig, GainParams};
use deck_soundboard::{
    PlayMode, Sound, SoundIcon, SoundId, Soundboard, SoundboardSettings, Target, Targets,
};
use gpui_kit::base::Root;
use gpui_kit::test::{TestEventExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Entity, ExternalPaths, FileDropEvent, MouseButton,
    MouseDownEvent, MouseUpEvent, PlatformInput, SharedString, TestAppContext, VisualTestContext,
    Window,
};
use menu::Menus;
use rizzy_deck::mod_key;
use rizzy_deck::pages::soundboard::SoundboardPage;
use rizzy_deck::palette::PaletteView;
use rizzy_deck::services::headless::{FakeSound, Headless, settle};
use rizzy_deck::services::{Audio, Backends, ChainTarget, OnConflict, Request};
use sound::FakeAudio;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A sound file of this length. It is not quite silent, so its waveform has a shape.
fn wav(seconds: f32) -> Vec<u8> {
    let rate = 8_000_u32;
    let frames = (seconds * rate as f32) as u32;
    let mut wav = Vec::new();
    wav.extend(b"RIFF");
    wav.extend((36 + frames * 2).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    wav.extend(1_u16.to_le_bytes());
    wav.extend(1_u16.to_le_bytes());
    wav.extend(rate.to_le_bytes());
    wav.extend((rate * 2).to_le_bytes());
    wav.extend(2_u16.to_le_bytes());
    wav.extend(16_u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend((frames * 2).to_le_bytes());
    for frame in 0..frames {
        wav.extend(((frame % 40) as i16 * 50).to_le_bytes());
    }
    wav
}

fn write(folder: &Path, name: &str, seconds: f32) -> PathBuf {
    std::fs::create_dir_all(folder).unwrap();
    let path = folder.join(name);
    std::fs::write(&path, wav(seconds)).unwrap();
    path
}

/// The page in a window, with everything around it.
struct Test<'a> {
    cx: &'a mut TestAppContext,
    page: Entity<SoundboardPage>,
    window: AnyWindowHandle,
    pad: Soundboard,
    app: Headless,
    folder: tempfile::TempDir,
}

impl<'a> Test<'a> {
    fn new(cx: &'a mut TestAppContext) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        Self::open(cx, app, folder)
    }

    /// Over a made-up audio system, with this mixer from an earlier run.
    fn with_mixer(cx: &'a mut TestAppContext, sound: &FakeSound, saved: Option<&str>) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let mut app = Headless::prepare(folder.path()).unwrap();
        if let Some(saved) = saved {
            let file = MixerConfig::file(&app.services.paths);
            std::fs::write(file, saved).unwrap();
        }
        let system = sound.clone();
        let backends = Backends {
            routing: Some(Arc::new(move || Ok(Arc::new(system.clone())))),
            audio: Some(Arc::new(|| Ok(Box::new(FakeAudio)))),
            ..app.backends()
        };
        app.run(backends).unwrap();
        Self::open(cx, app, folder)
    }

    fn open(cx: &'a mut TestAppContext, app: Headless, folder: tempfile::TempDir) -> Self {
        app.install(cx);
        let (page, window) = app.open_page::<SoundboardPage>(cx);
        let pad = app.services.soundboard.pad().unwrap();
        let mut test = Self {
            cx,
            page,
            window,
            pad,
            app,
            folder,
        };
        // Only an active window tells of what gets and loses the keyboard.
        test.act(|window, _| window.activate_window());
        test
    }

    /// With sounds of ten seconds.
    fn with(cx: &'a mut TestAppContext, names: &[&str]) -> Self {
        let mut test = Self::new(cx);
        let files: Vec<_> = names
            .iter()
            .map(|name| write(&test.files(), &format!("{name}.wav"), 10.0))
            .collect();
        let board = test
            .pad
            .library(|library| library.current_board().id.clone());
        for added in test.pad.import_files(&board, files) {
            added.unwrap();
        }
        test.wait_for_names(names);
        test
    }

    fn files(&self) -> PathBuf {
        self.folder.path().join("my files")
    }

    fn act(&mut self, act: impl FnOnce(&mut Window, &mut App)) {
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                act(window, cx);
                window.render_frame(cx);
            })
            .unwrap();
        self.cx.run_until_parked();
    }

    fn click(&mut self, id: impl Into<SharedString>) {
        let id = id.into();
        self.act(|window, cx| window.click(id, cx));
    }

    fn press(&mut self, keys: &[&str]) {
        for key in keys {
            self.act(|window, cx| window.press(key, cx));
        }
    }

    fn type_text(&mut self, text: &str) {
        self.act(|window, cx| window.input(text, cx));
    }

    fn shows(&mut self, id: impl Into<SharedString>) -> bool {
        let id = id.into();
        let mut found = false;
        self.act(|window, _| found = window.try_find(id).is_some());
        found
    }

    #[track_caller]
    fn wait_to_see(&mut self, id: &'static str) {
        let window = self.window;
        settle(self.cx, id, |cx| {
            let seen = cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.try_find(id).is_some()
            });
            seen.unwrap()
        });
    }

    fn names(&mut self) -> Vec<String> {
        self.page.read_with(self.cx, |page, _| page.sound_names())
    }

    #[track_caller]
    fn wait_for_names(&mut self, names: &[&str]) {
        let page = self.page.clone();
        settle(self.cx, &format!("showing {names:?}"), |cx| {
            page.read_with(cx, |page, _| page.sound_names()) == names
        });
        self.act(|_, _| {});
    }

    #[track_caller]
    fn wait(&mut self, what: &str, done: impl Fn(&Soundboard) -> bool) {
        let pad = self.pad.clone();
        settle(self.cx, what, |_| done(&pad));
        self.act(|_, _| {});
    }

    #[track_caller]
    fn wait_for_page(&mut self, what: &str, done: impl Fn(&SoundboardPage) -> bool) {
        let page = self.page.clone();
        settle(self.cx, what, |cx| page.read_with(cx, |page, _| done(page)));
        self.act(|_, _| {});
    }

    #[track_caller]
    fn sound(&self, name: &str) -> Sound {
        let sound = self.pad.library(|library| {
            let mut sounds = library.sounds();
            sounds
                .find(|(_, sound)| sound.name == name)
                .map(|(_, sound)| sound.clone())
        });
        sound.unwrap_or_else(|| panic!("there is no {name}"))
    }

    fn id(&self, name: &str) -> SoundId {
        self.sound(name).id
    }

    fn pad_of(&self, name: &str) -> SharedString {
        format!("sound-{}", self.id(name)).into()
    }

    fn set_mode(&mut self, name: &str, mode: PlayMode) {
        let id = self.id(name);
        self.pad
            .edit_library(|library| library.update_sound(&id, |sound| sound.mode = mode))
            .unwrap();
        self.cx.run_until_parked();
        self.act(|_, _| {});
    }

    fn boards(&self) -> Vec<String> {
        self.pad.library(|library| {
            let boards = library.boards().iter();
            boards.map(|board| board.name.clone()).collect()
        })
    }

    /// The name of the sound in the panel.
    fn edited(&mut self) -> String {
        self.page.read_with(self.cx, |page, cx| {
            page.details().unwrap().read(cx).sound().name.clone()
        })
    }

    fn voices(&self) -> usize {
        self.pad.player().voices().len()
    }

    /// Who hears sounds, and every reason that somebody does not, as a screen reader says it.
    #[track_caller]
    fn wait_for_status(&mut self, status: &str) {
        let window = self.window;
        settle(self.cx, status, |cx| {
            let seen = cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                let found = window.find("microphone-status");
                found.label().map(str::to_owned)
            });
            seen.unwrap().as_deref() == Some(status)
        });
    }

    /// Takes the way out of the first problem.
    fn repair(&mut self) {
        self.click("microphone-why");
        self.wait_to_see("way-out");
        self.click("way-out");
    }

    fn channel(&self, key: &str) -> ChannelConfig {
        let config = self.app.services.audio.config().unwrap();
        let mut channels = config.channels.into_iter();
        let is_it = |c: &ChannelConfig| c.source == SourceConfig::push(key);
        channels.find(is_it).unwrap()
    }

    fn set(&self, id: &str, value: f64) {
        self.app.services.settings.set_value(id, value).unwrap();
    }

    /// Whether anything is in a mix during the next moments.
    fn is_heard(&self, mix: MixId) -> bool {
        let mixer = self.app.services.audio.mixer().unwrap();
        let heard = mixer.tap(TapPoint::Mix(mix)).unwrap().into_receiver();
        // What was on its way before.
        let start = Instant::now();
        let mut loudest = 0.0_f32;
        while start.elapsed() < Duration::from_millis(400) {
            let Ok(chunk) = heard.recv_timeout(Duration::from_secs(5)) else {
                break;
            };
            if start.elapsed() > Duration::from_millis(100) {
                loudest = chunk
                    .samples()
                    .iter()
                    .fold(loudest, |max, s| max.max(s.abs()));
            }
        }
        loudest > 0.001
    }
}

#[gpui_kit::test]
fn an_empty_board_asks_for_files_and_adds_what_is_chosen(cx: &mut TestAppContext) {
    let mut test = Test::new(cx);
    assert!(test.names().is_empty());
    test.click("choose-files");
    assert!(test.cx.did_prompt_for_paths());
    let good = write(&test.files(), "Horn.wav", 1.0);
    let bad = test.files().join("notes.mp3");
    std::fs::write(&bad, "not a sound").unwrap();
    let paths = vec![good, bad];
    test.cx.simulate_path_prompt_response(|_| Some(paths));
    test.wait_for_names(&["Horn"]);
    // The strip stays, because of the file that is no sound.
    test.wait_to_see("dismiss-import");
    test.click("dismiss-import");
    assert!(!test.shows("import"));
}

#[gpui_kit::test]
fn files_and_folders_can_be_dropped(cx: &mut TestAppContext) {
    let mut test = Test::new(cx);
    let files = test.files();
    let one = write(&files, "One.wav", 0.5);
    write(&files.join("more/deeper"), "Three.wav", 0.5);
    write(&files.join("more"), "Two.wav", 0.5);
    std::fs::write(files.join("more/readme.txt"), "hello").unwrap();
    let paths = ExternalPaths([one, files.join("more")].into_iter().collect());
    let position = gpui_kit::point(gpui_kit::px(600.0), gpui_kit::px(400.0));
    test.act(|window, cx| {
        for event in [
            FileDropEvent::Entered { position, paths },
            FileDropEvent::Pending { position },
        ] {
            window.dispatch_event(PlatformInput::FileDrop(event), cx);
        }
    });
    assert!(test.shows("drop-files"));
    test.act(|window, cx| {
        let event = FileDropEvent::Submit { position };
        window.dispatch_event(PlatformInput::FileDrop(event), cx);
    });
    test.wait_for_names(&["One", "Three", "Two"]);
    assert!(!test.shows("drop-files"));
}

#[gpui_kit::test]
fn a_click_plays_as_the_mode_says(cx: &mut TestAppContext) {
    let mut test = Test::with(cx, &["Horn"]);
    let pad = test.pad_of("Horn");
    test.set_mode("Horn", PlayMode::Overlap);
    test.click(pad.clone());
    test.click(pad.clone());
    assert_eq!(test.voices(), 2);
    test.wait_for_page("playing", |page| page.playing_count() == 1);
    test.click("stop-all");
    test.wait("silence", |pad| pad.player().voices().is_empty());

    test.set_mode("Horn", PlayMode::Restart);
    test.click(pad.clone());
    test.click(pad.clone());
    test.wait("one voice", |pad| pad.player().voices().len() == 1);
    // The button on the pad.
    test.wait_for_page("playing", |page| page.playing_count() == 1);
    test.click("stop");
    test.wait("silence", |pad| pad.player().voices().is_empty());

    test.set_mode("Horn", PlayMode::Toggle);
    test.click(pad.clone());
    assert_eq!(test.voices(), 1);
    test.click(pad);
    test.wait("silence", |pad| pad.player().voices().is_empty());
}

#[gpui_kit::test]
fn a_held_pad_plays_until_it_is_released(cx: &mut TestAppContext) {
    let mut test = Test::with(cx, &["Drums"]);
    test.set_mode("Drums", PlayMode::Hold);
    let pad = test.pad_of("Drums");
    test.act(|window, cx| {
        let at = window.find(pad).bounds().center();
        window.pointer_down(at, MouseButton::Left, cx);
    });
    std::thread::sleep(Duration::from_millis(60));
    assert_eq!(test.voices(), 1);
    test.act(|window, cx| {
        let at = gpui_kit::point(gpui_kit::px(5.0), gpui_kit::px(5.0));
        window.pointer_up(at, MouseButton::Left, cx);
    });
    test.wait("silence", |pad| pad.player().voices().is_empty());

    test.act(|window, cx| window.key_down("space", false, cx));
    assert_eq!(test.voices(), 1);
    test.act(|window, cx| window.key_up("space", cx));
    test.wait("silence", |pad| pad.player().voices().is_empty());
}

#[gpui_kit::test]
fn the_keyboard_plays_and_arranges(cx: &mut TestAppContext) {
    let mut test = Test::with(cx, &["A", "B", "C"]);
    test.press(&["right", "enter"]);
    let playing: Vec<_> = test.pad.player().voices();
    assert_eq!(playing[0].sound, test.id("B"));
    test.press(&["escape"]);
    test.wait("silence", |pad| pad.player().voices().is_empty());

    test.press(&["alt-left"]);
    test.wait_for_names(&["B", "A", "C"]);
    test.press(&["alt-right"]);
    test.wait_for_names(&["A", "B", "C"]);
    test.press(&["alt-right"]);
    test.wait_for_names(&["A", "C", "B"]);
    // There is nothing behind the last one.
    test.press(&["alt-right"]);
    test.press(&["home", "delete"]);
    test.wait_to_see("ok");
    test.press(&["escape"]);
    // The dialog leaves before the grid has the keyboard again.
    test.cx.executor().advance_clock(Duration::from_secs(1));
    assert!(!test.shows("ok"));
    assert_eq!(test.names(), ["A", "C", "B"]);
    test.press(&["delete"]);
    test.click("ok");
    test.wait_for_names(&["C", "B"]);
}

#[gpui_kit::test]
fn pads_are_dragged_to_a_place_and_to_a_board(cx: &mut TestAppContext) {
    let mut test = Test::with(cx, &["A", "B", "C"]);
    let (a, c) = (test.pad_of("A"), test.pad_of("C"));
    test.act(|window, cx| {
        let (from, to) = (window.find(a).bounds(), window.find(c).bounds());
        let behind = gpui_kit::point(to.right() - gpui_kit::px(8.0), to.center().y);
        window.drag(from.center(), behind, cx);
    });
    test.wait_for_names(&["B", "C", "A"]);
    assert_eq!(test.voices(), 0, "a dragged pad is not clicked");

    let other = (test.pad)
        .edit_library(|library| library.add_board("Other"))
        .unwrap();
    test.cx.run_until_parked();
    let (b, tab) = (
        test.pad_of("B"),
        SharedString::from(format!("board-{other}")),
    );
    test.act(|window, cx| window.drag_to(b, tab.clone(), cx));
    test.wait_for_names(&["C", "A"]);
    test.click(tab);
    test.wait_for_names(&["B"]);
}

#[gpui_kit::test]
fn boards_are_added_named_moved_and_deleted(cx: &mut TestAppContext) {
    let mut test = Test::with(cx, &["Horn"]);
    test.click("add-board");
    test.wait_to_see("board-name");
    test.type_text("Games");
    test.press(&["enter"]);
    test.wait("the name", |pad| {
        pad.library(|library| library.current_board().name == "Games")
    });
    assert_eq!(test.boards(), ["Sounds", "Games"]);
    test.wait_for_names(&[]);

    // The tabs have the keyboard now.
    test.press(&["alt-left"]);
    test.wait("the move", |pad| {
        pad.library(|library| library.boards()[0].name == "Games")
    });
    test.press(&["right"]);
    test.wait_for_names(&["Horn"]);
    test.press(&["left"]);
    test.wait_for_names(&[]);
    // Nothing is lost with an empty board, so there is no question.
    test.press(&["delete"]);
    test.wait("the deletion", |pad| pad.boards().len() == 1);
    test.wait_for_names(&["Horn"]);

    // From the menu.
    test.click("board-menu");
    test.press(&["down", "enter"]);
    test.wait_to_see("board-name");
    test.type_text("Stream");
    test.press(&["enter"]);
    test.wait("the name", |pad| pad.boards()[0].name == "Stream");
}

#[gpui_kit::test]
fn search_finds_sounds_on_every_board(cx: &mut TestAppContext) {
    let mut test = Test::with(cx, &["Air horn", "Applause"]);
    let games = (test.pad)
        .edit_library(|library| library.add_board("Games"))
        .unwrap();
    let file = write(&test.files(), "Horn section.wav", 5.0);
    test.pad
        .import_files(&games, [file])
        .pop()
        .unwrap()
        .unwrap();
    let applause = test.id("Applause");
    test.pad
        .edit_library(|library| {
            library.update_sound(&applause, |sound| sound.tags = vec!["crowd".into()])
        })
        .unwrap();
    test.cx.run_until_parked();

    test.press(&[mod_key!("f")]);
    test.type_text("horn");
    let mut names = test.names();
    names.sort();
    assert_eq!(names, ["Air horn", "Horn section"]);
    // Enter plays the best one.
    let best = test.names()[0].clone();
    test.press(&["enter"]);
    assert_eq!(test.pad.player().voices()[0].sound, test.id(&best));

    test.press(&["escape"]);
    test.wait_for_names(&["Air horn", "Applause"]);
    test.press(&[mod_key!("f")]);
    test.type_text("crow");
    assert_eq!(test.names(), ["Applause"]);
}

#[gpui_kit::test]
fn a_sound_is_changed_in_its_panel(cx: &mut TestAppContext) {
    let mut test = Test::with(cx, &["Horn", "Bell"]);
    test.press(&["e"]);
    assert!(test.shows("sound-details"));
    test.press(&["escape"]);
    assert!(!test.shows("sound-details"));
    let bell = test.pad_of("Bell");
    test.act(|window, cx| window.within(bell).click("edit", cx));
    assert_eq!(test.edited(), "Bell");
    assert_eq!(test.voices(), 0, "the pad behind the button is not clicked");
    let horn = test.pad_of("Horn");
    test.act(|window, cx| window.within(horn).click("edit", cx));

    // The name.
    test.press(&["f2"]);
    test.click("sound-name");
    test.press(&[mod_key!("a")]);
    test.type_text("Air horn");
    test.press(&["enter"]);
    test.wait_for_names(&["Air horn", "Bell"]);

    // Both ends of the cut, by pointer and by key.
    test.wait_to_see("trim-start");
    test.act(|window, cx| {
        let from = window.find("trim-start").bounds().center();
        let to = from + gpui_kit::point(gpui_kit::px(60.0), gpui_kit::px(0.0));
        window.drag(from, to, cx);
    });
    test.wait("the cut", |pad| {
        pad.library(|library| library.current_board().sounds[0].trim_start > Duration::from_secs(1))
    });
    test.click("trim-end");
    test.press(&["left"]);
    test.wait("the end", |pad| {
        pad.library(|library| library.current_board().sounds[0].trim_end.is_some())
    });
    test.click("reset-cut");
    test.wait("the whole file", |pad| {
        let sound = pad.library(|library| library.current_board().sounds[0].clone());
        sound.trim_start.is_zero() && sound.trim_end.is_none()
    });

    // How it plays.
    test.click("loop");
    test.click("mode");
    test.press(&["home", "right", "right", "right"]);
    test.click("targets");
    test.press(&["home", "right"]);
    test.wait("the rest", |pad| {
        let sound = pad.library(|library| library.current_board().sounds[0].clone());
        sound.looped && sound.mode == PlayMode::Hold && sound.targets == Targets::Monitor
    });

    // Another pad changes the panel.
    let bell = test.pad_of("Bell");
    test.set_mode("Bell", PlayMode::Toggle);
    test.click(bell);
    assert_eq!(test.edited(), "Bell");
    test.click("close-details");
    assert!(!test.shows("sound-details"));
}

#[gpui_kit::test]
fn a_preview_is_not_for_others(cx: &mut TestAppContext) {
    let mut test = Test::with(cx, &["Horn"]);
    assert!(test.sound("Horn").targets.contains(Target::Microphone));
    test.press(&["e"]);
    test.wait_to_see("trim-start");
    test.click("preview");
    let voices = test.pad.player().voices();
    assert_eq!(voices.len(), 1);
    assert_eq!(voices[0].targets, Targets::Monitor);
    test.wait_for_page("playing", |page| page.playing_count() == 1);
    test.click("preview");
    test.wait("silence", |pad| pad.player().voices().is_empty());
}

#[gpui_kit::test]
fn a_shortcut_that_is_recorded_holds_a_sound(cx: &mut TestAppContext) {
    let mut test = Test::with(cx, &["Drums"]);
    test.set_mode("Drums", PlayMode::Hold);
    test.press(&["e"]);
    test.act(|window, cx| {
        window.within("sound-details").scroll(
            "times",
            gpui_kit::ScrollDelta::Lines(gpui_kit::point(0.0, -40.0)),
            cx,
        );
    });
    test.click("record");
    let keys = test.app.keys.clone();
    settle(test.cx, "the recording", |_| {
        keys.finish_capture(Ok("F13".parse().unwrap()))
    });
    test.wait("the shortcut", |pad| {
        pad.library(|library| library.current_board().sounds[0].shortcut.is_some())
    });
    let id = format!("soundboard:sound.{}", test.id("Drums"));
    // A lone F13 works with more modifiers held from the start.
    let has = |count: usize| {
        keys.wait_for(|bound| {
            bound
                .iter()
                .any(|spec| spec.id == id && spec.also.len() == count)
        })
    };
    assert!(has(15));
    assert!(test.shows("more-modifiers"));
    keys.press(&id);
    test.wait("playing", |pad| pad.player().voices().len() == 1);
    keys.release(&id);
    test.wait("silence", |pad| pad.player().voices().is_empty());
}

#[gpui_kit::test]
fn a_board_travels_in_a_folder(cx: &mut TestAppContext) {
    let mut test = Test::with(cx, &["Horn", "Bell"]);
    let horn = test.id("Horn");
    test.pad
        .edit_library(|library| {
            library.update_sound(&horn, |sound| {
                sound.icon = Some(SoundIcon::Emoji("\u{1f4e3}".into()));
            })
        })
        .unwrap();
    let exported = test.folder.path().join("exported");
    std::fs::create_dir_all(&exported).unwrap();
    let page = test.page.clone();
    test.act(|_, cx| page.update(cx, |page, cx| page.export_board(cx)));
    let target = exported.clone();
    test.cx
        .simulate_path_prompt_response(|_| Some(vec![target]));
    let bundle = exported.join("Sounds.soundboard");
    let written = bundle.clone();
    test.wait("the export", move |_| written.join("board.json").is_file());

    // A board can be dropped like files.
    test.cx.run_until_parked();
    let page = test.page.clone();
    test.act(|_, cx| page.update(cx, |page, cx| page.import(vec![bundle], cx)));
    test.wait("the import", |pad| pad.boards().len() == 2);
    let copy = test.pad.library(|library| library.boards()[1].clone());
    let names: Vec<_> = copy
        .sounds
        .iter()
        .map(|sound| sound.name.as_str())
        .collect();
    assert_eq!(names, ["Horn", "Bell"]);
    assert_ne!(copy.sounds[0].id, horn);
    assert!(copy.sounds[0].icon.is_some());
}

#[gpui_kit::test]
fn a_command_plays_a_sound_by_its_name(cx: &mut TestAppContext) {
    let mut test = Test::with(cx, &["Air horn"]);
    let play = Invocation::with_args("soundboard.play", "Air horn");
    (test.app.services.commands).invoke(&play).unwrap();
    test.wait_for_page("the pad", |page| page.playing_count() == 1);
}

#[gpui_kit::test]
fn the_palette_plays_a_sound(cx: &mut TestAppContext) {
    let mut test = Test::with(cx, &["Air horn"]);
    test.app.services.request(Request::ShowPalette);
    let mut found = None;
    settle(test.cx, "opening the palette", |cx| {
        found = cx.windows().into_iter().find_map(|window| {
            let root = window.downcast::<Root>()?;
            let view = root.read_with(cx, |root, _| root.view().clone()).ok()?;
            Some((view.downcast::<PaletteView>().ok()?, window))
        });
        found.is_some()
    });
    let (view, palette) = found.unwrap();
    let row = format!("soundboard.play.{}", test.id("Air horn"));
    test.cx
        .update_window(palette, |_, window, cx| {
            view.update(cx, |view, cx| view.set_query("air horn", window, cx));
        })
        .unwrap();
    settle(test.cx, "finding the sound", |cx| {
        view.read_with(cx, |view, _| {
            let selected = view.selected_row();
            selected.is_some_and(|selected| selected.id.contains(&row))
        })
    });
    (test.cx)
        .update_window(palette, |_, window, cx| {
            window.render_frame(cx);
            view.update(cx, |view, cx| view.focus(window, cx));
            window.render_frame(cx);
            window.press("enter", cx);
        })
        .unwrap();
    test.wait_for_page("the pad", |page| page.playing_count() == 1);
}

#[gpui_kit::test]
fn volumes_are_kept_and_follow_the_settings(cx: &mut TestAppContext) {
    let mut test = Test::with(cx, &["Horn"]);
    let settings = test.app.services.settings.clone();
    let volume = |settings: &SettingsStore| settings.get::<SoundboardSettings>().microphone_volume;
    test.act(|window, cx| {
        let row = window.find("What others hear").bounds();
        // The slider begins behind the name, and ends the row.
        let place = gpui_kit::point(row.right() - gpui_kit::px(110.0), row.center().y);
        window.drag(place, place, cx);
    });
    let quieter = volume(&settings);
    assert!(quieter < 0.9, "{quieter}");
    // A double click leads back to 100 %.
    test.act(|window, cx| {
        let position = window.find("What others hear").bounds().center();
        for event in [
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position,
                click_count: 2,
                ..Default::default()
            }),
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position,
                click_count: 2,
                ..Default::default()
            }),
        ] {
            window.dispatch_event(event, cx);
        }
    });
    assert_eq!(volume(&settings), 1.0);
}

#[gpui_kit::test]
fn everything_is_there_after_a_restart(cx: &mut TestAppContext) {
    let mut test = Test::with(cx, &["A", "B"]);
    test.press(&["alt-right"]);
    test.wait_for_names(&["B", "A"]);
    let Test { app, folder, .. } = test;
    drop(app);
    let app = Headless::start(folder.path()).unwrap();
    let pad = app.services.soundboard.pad().unwrap();
    let names = pad.library(|library| {
        let sounds = library.current_board().sounds.iter();
        sounds.map(|sound| sound.name.clone()).collect::<Vec<_>>()
    });
    assert_eq!(names, ["B", "A"]);
}

#[gpui_kit::test]
fn a_broken_library_is_explained(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    let data = app.services.paths.data_subdir("soundboard").unwrap();
    std::fs::write(data.join("library.json"), "{ nonsense").unwrap();
    app.run(app.backends()).unwrap();
    app.install(cx);
    let (_, window) = app.open_page::<SoundboardPage>(cx);
    let text = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.find("unavailable").label().map(str::to_owned)
        })
        .unwrap();
    assert!(text.unwrap().contains("library.json"));
    let requests = app.requests.clone();
    cx.update_window(window, |_, window, cx| {
        window.click("show-list", cx);
        window.click("restart", cx);
        // Before the application itself takes it.
        assert!(
            requests
                .try_iter()
                .any(|request| matches!(request, Request::Restart))
        );
    })
    .unwrap();
    let opened = app.opened.clone();
    settle(cx, "showing the file", |_| {
        opened
            .list()
            .iter()
            .any(|path| path.ends_with("library.json"))
    });
}

#[gpui_kit::test]
fn no_held_pad_is_forgotten(cx: &mut TestAppContext) {
    let mut test = Test::with(cx, &["A", "B"]);
    test.set_mode("A", PlayMode::Hold);
    test.set_mode("B", PlayMode::Hold);
    let is_silent = |pad: &Soundboard| pad.player().voices().is_empty();

    // The keyboard goes to the tabs while the key is down.
    test.act(|window, cx| window.key_down("space", false, cx));
    assert_eq!(test.voices(), 1);
    test.press(&["up"]);
    test.act(|window, cx| window.key_up("space", cx));
    test.wait("silence after leaving the grid", is_silent);

    // Two keys hold two pads, and neither is at its pad when it goes up.
    test.press(&["down", "home"]);
    test.act(|window, cx| window.key_down("space", false, cx));
    test.press(&["right"]);
    test.act(|window, cx| window.key_down("enter", false, cx));
    test.wait("both", |pad| pad.player().voices().len() == 2);
    test.act(|window, cx| window.key_up("space", cx));
    let b = test.id("B");
    test.wait("only the second", |pad| {
        let voices = pad.player().voices();
        voices.len() == 1 && voices[0].sound == b
    });
    test.act(|window, cx| window.key_up("enter", cx));
    test.wait("silence", is_silent);
}

#[gpui_kit::test]
fn a_pad_can_be_held_again_after_stopping_everything(cx: &mut TestAppContext) {
    let mut test = Test::with(cx, &["A"]);
    test.set_mode("A", PlayMode::Hold);
    test.act(|window, cx| window.key_down("space", false, cx));
    assert_eq!(test.voices(), 1);
    test.wait_for_page("playing", |page| page.playing_count() == 1);
    test.press(&["escape"]);
    test.wait("silence", |pad| pad.player().voices().is_empty());
    test.act(|window, cx| window.key_up("space", cx));
    test.act(|window, cx| window.key_down("space", false, cx));
    test.wait("playing again", |pad| pad.player().voices().len() == 1);
}

#[gpui_kit::test]
fn quick_changes_are_not_lost_to_older_news(cx: &mut TestAppContext) {
    let mut test = Test::with(cx, &["Horn", "Bell"]);
    test.press(&["e"]);
    test.wait_to_see("trim-start");
    test.click("trim-start");
    let before = test.sound("Horn").trim_start;
    let bell = test.id("Bell");
    for round in 0..20_u32 {
        let pad = test.pad.clone();
        let bell = bell.clone();
        test.cx
            .update_window(test.window, |_, window, cx| {
                window.render_frame(cx);
                window.press("right", cx);
                // Tells the page of a library without the change that still waits.
                pad.edit_library(|library| {
                    library.update_sound(&bell, |sound| sound.name = format!("Bell {round}"))
                })
                .unwrap();
            })
            .unwrap();
        for _ in 0..round % 6 {
            test.cx.executor().tick();
        }
    }
    test.act(|_, _| {});
    let moved = test.sound("Horn").trim_start - before;
    assert_eq!(moved, Duration::from_millis(200));
}

#[gpui_kit::test]
fn a_typed_board_name_is_kept(cx: &mut TestAppContext) {
    let mut test = Test::with(cx, &["Horn"]);
    test.click("add-board");
    test.wait_to_see("board-name");
    test.type_text("Games");
    test.press(&[mod_key!("n")]);
    test.wait("the third board", |pad| pad.boards().len() == 3);
    assert_eq!(test.boards()[..2], ["Sounds", "Games"]);

    test.wait_to_see("board-name");
    test.type_text("Stream");
    let Test {
        page,
        pad,
        window,
        cx,
        ..
    } = test;
    drop(page);
    cx.update_window(window, |_, window, _| window.remove_window())
        .unwrap();
    settle(cx, "the name", |_| {
        pad.boards().iter().any(|board| board.name == "Stream")
    });
}

#[gpui_kit::test]
fn files_that_leave_are_forgotten(cx: &mut TestAppContext) {
    let mut test = Test::with(cx, &["A", "B"]);
    let file = write(&test.files(), "One.wav", 0.5);
    let position = gpui_kit::point(gpui_kit::px(600.0), gpui_kit::px(400.0));
    let send = |test: &mut Test, event: FileDropEvent| {
        test.act(|window, cx| {
            window.dispatch_event(PlatformInput::FileDrop(event), cx);
        });
    };
    let paths = ExternalPaths([file].into_iter().collect());
    send(&mut test, FileDropEvent::Entered { position, paths });
    send(&mut test, FileDropEvent::Pending { position });
    assert!(test.shows("drop-files"));
    send(&mut test, FileDropEvent::Exited);
    assert!(!test.shows("drop-files"));

    // Nor are they there when a pad is dragged.
    let (a, b) = (test.pad_of("A"), test.pad_of("B"));
    test.act(|window, cx| {
        let from = window.find(a).bounds().center();
        let to = window.find(b).bounds().center();
        window.pointer_down(from, MouseButton::Left, cx);
        window.pointer_move(from + (to - from) * 0.5, Some(MouseButton::Left), cx);
        window.pointer_move(to, Some(MouseButton::Left), cx);
    });
    assert!(!test.shows("drop-files"));
}

#[gpui_kit::test]
fn an_import_is_finished_after_the_window_is_closed(cx: &mut TestAppContext) {
    let test = Test::new(cx);
    let one = write(&test.files(), "One.wav", 5.0);
    let two = write(&test.files(), "Two.wav", 5.0);
    let page = test.page.clone();
    test.cx
        .update_window(test.window, |_, window, cx| {
            page.update(cx, |page, cx| {
                page.import(vec![one], cx);
                page.import(vec![two], cx);
            });
            window.remove_window();
        })
        .unwrap();
    let Test {
        page: view, pad, ..
    } = test;
    drop((page, view));
    settle(cx, "both imports", |_| {
        pad.library(|library| library.sounds().count()) == 2
    });
}

#[gpui_kit::test]
fn the_keyboard_never_leaves_what_is_seen_of_the_panel(cx: &mut TestAppContext) {
    let mut test = Test::with(cx, &["Horn"]);
    // The tabs and the grid are places of their own for Tab.
    for id in ["boards", "sounds"] {
        let mut there = false;
        for _ in 0..40 {
            test.press(&["tab"]);
            test.act(|window, _| there = window.find(id).focused() == Some(true));
            if there {
                break;
            }
        }
        assert!(there, "Tab does not lead to {id}");
    }
    let window = test.window;
    VisualTestContext::from_window(window, test.cx)
        .simulate_resize(gpui_kit::size(gpui_kit::px(1080.0), gpui_kit::px(560.0)));
    test.press(&["e"]);
    test.wait_to_see("trim-start");
    let mut reached = Vec::new();
    for _ in 0..60 {
        test.press(&["tab"]);
        test.act(|window, _| {
            let panel = window.find("sound-details").bounds();
            for id in ["trim-end-time", "preview", "loop", "color", "tag-field"] {
                let control = window.find(id);
                if control.focused() == Some(true) {
                    let bounds = control.bounds();
                    assert!(
                        bounds.top() >= panel.top() && bounds.bottom() <= panel.bottom(),
                        "{id} is at {bounds:?}, the panel at {panel:?}"
                    );
                    reached.push(id);
                }
            }
        });
        if reached.last() == Some(&"tag-field") {
            break;
        }
    }
    assert_eq!(
        reached,
        ["trim-end-time", "preview", "loop", "color", "tag-field"]
    );
}

#[gpui_kit::test]
fn a_mixer_that_is_off_is_not_called_audible(cx: &mut TestAppContext) {
    let mut test = Test::with(cx, &["Horn"]);
    let settings = test.app.services.settings.clone();
    settings.set_value("audio.enabled", false).unwrap();
    test.wait_to_see("no-mixer");
    let mut status = None;
    test.act(|window, _| {
        status = (window.find("microphone-status").label()).map(str::to_owned);
        assert!(window.try_find("microphone-why").is_none());
    });
    assert!(status.unwrap().starts_with("Nobody hears sounds"));
    test.click("way-out");
    let window = test.window;
    settle(test.cx, "the mixer", |cx| {
        let gone = cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.try_find("no-mixer").is_none()
        });
        gone.unwrap()
    });
}

#[gpui_kit::test]
fn times_are_typed(cx: &mut TestAppContext) {
    let mut test = Test::with(cx, &["Horn"]);
    test.press(&["e"]);
    test.wait_to_see("trim-start");
    let type_time = |test: &mut Test, id: &'static str, text: &str| {
        test.click(id);
        test.press(&[mod_key!("a")]);
        test.type_text(text);
        test.press(&["enter"]);
    };
    type_time(&mut test, "trim-start-time", "1.5");
    type_time(&mut test, "trim-end-time", "0:04");
    // None of these is a time.
    type_time(&mut test, "trim-start-time", "soon");
    type_time(&mut test, "fade-in-time", "0.25");
    let sound = test.sound("Horn");
    assert_eq!(sound.trim_start, Duration::from_millis(1500));
    assert_eq!(sound.trim_end, Some(Duration::from_secs(4)));
    assert_eq!(sound.fade_in, Duration::from_millis(250));
}

#[gpui_kit::test]
fn an_emoji_is_chosen_by_keyboard(cx: &mut TestAppContext) {
    let mut test = Test::with(cx, &["Horn"]);
    test.press(&["e"]);
    test.click("emoji-button");
    for _ in 0..6 {
        test.press(&["tab"]);
        let mut there = false;
        test.act(|window, _| {
            there = window.find("emoji-grid").focused() == Some(true);
        });
        if there {
            break;
        }
    }
    test.press(&["down", "right", "enter"]);
    test.wait("the emoji", |pad| {
        pad.library(|library| library.current_board().sounds[0].icon.is_some())
    });
    assert!(!test.shows("emoji-grid"));
}

#[gpui_kit::test]
fn a_screen_reader_can_play_held_pads_and_trim(cx: &mut TestAppContext) {
    let mut test = Test::with(cx, &["Drums"]);
    test.set_mode("Drums", PlayMode::Hold);
    test.press(&["e"]);
    test.wait_to_see("trim-start");
    let window = test.window;
    VisualTestContext::from_window(window, test.cx).simulate_accessibility_activation();
    let mut tree = None;
    test.act(|window, _| tree = window.debug_a11y_tree_json());
    let tree = tree.unwrap();
    let actions = |id: &str| {
        // From its name in the tree to the end of its list of actions.
        let (_, node) = tree.split_once(&format!("Name(\\\"{id}\\\")")).unwrap();
        let (_, actions) = node.split_once("\"on_action\": [").unwrap();
        actions.split_once(']').unwrap().0.to_owned()
    };
    assert!(actions(&test.pad_of("Drums")).contains("Click"));
    for handle in ["trim-start", "fade-in", "fade-out", "trim-end"] {
        let actions = actions(handle);
        for action in ["Increment", "Decrement", "SetValue"] {
            assert!(actions.contains(action), "{handle}: {actions}");
        }
    }
}

#[gpui_kit::test]
fn the_shortcut_that_stops_everything_is_that_of_the_command(cx: &mut TestAppContext) {
    let mut test = Test::with(cx, &["Rain"]);
    let shortcuts = test.app.services.shortcuts.clone();
    let stop = CommandId::new("soundboard.stop_all");
    let keys = |text: &str| text.parse::<deck_core::shortcut::Shortcut>().unwrap();
    test.click("board-keys-button");
    let label = |test: &mut Test, id: &'static str| {
        let mut label = String::new();
        test.act(|window, _| {
            label = window
                .within(id)
                .find("record")
                .label()
                .unwrap_or_default()
                .into();
        });
        label
    };
    assert_eq!(
        label(&mut test, "soundboard.stop_all"),
        "Record a shortcut for Stop all sounds"
    );
    // Whoever changes it, there is only one.
    let bound = shortcuts.bind(&stop, Some(keys("Ctrl+F12")), OnConflict::Refuse);
    bound.unwrap();
    test.cx.run_until_parked();
    assert_eq!(
        label(&mut test, "soundboard.stop_all"),
        "Stop all sounds: Ctrl+F12"
    );
    test.act(|window, cx| {
        window.within("soundboard.stop_all").click("clear", cx);
    });
    assert_eq!(shortcuts.of(&stop), None);
}

#[gpui_kit::test]
fn a_quiet_sound_is_normalized(cx: &mut TestAppContext) {
    let mut test = Test::with(cx, &["Rain"]);
    let pad = test.pad_of("Rain");
    test.click(pad);
    test.press(&["e"]);
    test.wait_to_see("normalize");
    test.click("normalize");
    // The file is so quiet that even the loudest volume leaves it below full scale.
    test.wait("the volume", |pad| {
        pad.library(|library| library.sounds().all(|(_, sound)| sound.volume == 2.0))
    });
}

/// The mixer of somebody who had both channels of the soundboard everywhere but in the microphone, as
/// it was written before the soundboard had one channel.
const SAVED: &str = r#"{
    "version": 2,
    "next_channel_id": 9,
    "channels": [
        { "id": 1, "name": "Microphone", "icon": "mic",
          "source": { "type": "device", "device": "default" },
          "monitor": { "muted": true }, "to_microphone": true },
        { "id": 2, "name": "Soundboard (Monitor)", "icon": "music",
          "source": { "type": "push", "key": "soundboard.monitor" }, "to_microphone": false },
        { "id": 3, "name": "Soundboard (Stream)", "icon": "music",
          "source": { "type": "push", "key": "soundboard.stream" }, "to_microphone": false }
    ],
    "monitor": { "device": "default" },
    "stream": { "device": "none" },
    "microphone": { "device": { "id": "pulseaudio:rizzy_deck.microphone_feed" } }
}"#;
const FINE: &str = "Others hear sounds through the virtual microphone";
const NOT_SENT: &str = "Only you hear sounds: Sounds are not sent to the virtual microphone, so calls \
                        do not hear them.";
const VIRTUAL: &str = "rizzy_deck.microphone";

#[gpui_kit::test]
fn a_saved_mixer_without_sounds_in_calls_is_explained_and_repaired(cx: &mut TestAppContext) {
    let mut test = Test::with_mixer(cx, &FakeSound::default(), Some(SAVED));
    test.wait_for_status(NOT_SENT);
    let calls = test.channel(SPLIT_KEY);
    assert_eq!(calls.name, "Soundboard");
    assert!(!calls.to_microphone, "nothing is repaired in secret");
    // What the line in the mixer goes by.
    let sends = |test: &Test| Audio::sends_sounds(&test.app.services.audio.config().unwrap());
    assert!(!sends(&test));
    test.repair();
    test.wait_for_status(FINE);
    let now = test.channel(SPLIT_KEY);
    let expected = ChannelConfig {
        to_microphone: true,
        ..calls
    };
    assert_eq!(now, expected, "and nothing else");
    assert!(sends(&test));
    test.act(|window, _| assert!(window.try_find("microphone-why").is_none()));

    // Taken out again elsewhere, while the page is open, and muted as a whole.
    let mixer = test.app.services.audio.mixer().unwrap();
    let id = now.id;
    mixer.set_send_muted(id, MixId::Microphone, true).unwrap();
    mixer.set_muted(id, true).unwrap();
    test.wait_for_status(
        "Nobody hears sounds: Sounds are not sent to the virtual microphone, so calls do not hear \
         them. The soundboard is muted for you in the mixer.",
    );
    test.repair();
    test.wait_for_status("Only others hear sounds: The soundboard is muted for you in the mixer.");
    // Into the mix that the button is about, and into no other.
    let now = test.channel(SPLIT_KEY);
    assert!(now.to_microphone && !now.muted && now.monitor.muted && now.stream.muted);
    test.repair();
    test.wait_for_status(FINE);
    let now = test.channel(SPLIT_KEY);
    assert!(now.to_microphone && !now.monitor.muted && now.stream.muted);
}

/// Linked faders move together, but a repair is about one of them.
#[gpui_kit::test]
fn a_repair_does_not_make_the_other_side_loud(cx: &mut TestAppContext) {
    let mut test = Test::with_mixer(cx, &FakeSound::default(), None);
    test.wait_for_status(FINE);
    let mixer = test.app.services.audio.mixer().unwrap();
    for (mix, other, status) in [
        (MixId::Stream, MixId::Monitor, NOT_SENT),
        (
            MixId::Monitor,
            MixId::Stream,
            "Only others hear sounds: The soundboard is muted for you in the mixer.",
        ),
    ] {
        let id = test.channel(SPLIT_KEY).id;
        mixer.set_linked(id, false).unwrap();
        mixer.set_fader(id, other, -20.0).unwrap();
        mixer.set_fader(id, mix, deck_audio::gain::MIN_DB).unwrap();
        mixer.set_linked(id, true).unwrap();
        test.wait_for_status(status);
        test.repair();
        test.wait_for_status(FINE);
        let now = test.channel(SPLIT_KEY);
        assert_eq!(
            (now.send(mix).gain_db, now.send(other).gain_db),
            (0.0, -20.0)
        );
        assert!(now.linked);
    }
}

#[gpui_kit::test]
fn every_reason_for_silence_is_told_and_repaired(cx: &mut TestAppContext) {
    let mut test = Test::with_mixer(cx, &FakeSound::default(), None);
    test.wait_for_status(FINE);
    let mixer = test.app.services.audio.mixer().unwrap();

    // The volumes of the page.
    test.set("soundboard.monitor_volume", 0.0);
    test.wait_for_status("Only others hear sounds: The volume of what I hear is at 0 %.");
    test.repair();
    test.wait_for_status(FINE);
    test.set("soundboard.microphone_volume", 0.0);
    test.wait_for_status("Only you hear sounds: The volume of what others hear is at 0 %.");
    test.repair();
    test.wait_for_status(FINE);
    test.set("soundboard.volume", 0.0);
    test.wait_for_status("Nobody hears sounds: The volume of all sounds is at 0 %.");
    test.repair();
    test.wait_for_status(FINE);

    // The channel in the mixer comes after them, and has a say of its own.
    let own = test.channel(SPLIT_KEY).id;
    // The mixer, one side after the other in the same list.
    mixer.set_send_muted(own, MixId::Monitor, true).unwrap();
    test.wait_for_status("Only others hear sounds: The soundboard is muted for you in the mixer.");
    mixer.set_mix_muted(MixId::Microphone, true).unwrap();
    test.wait_for_status(
        "Nobody hears sounds: The microphone mix is muted. The soundboard is muted for you in the \
         mixer.",
    );
    test.repair();
    test.wait_for_status("Only others hear sounds: The soundboard is muted for you in the mixer.");
    test.repair();
    test.wait_for_status(FINE);
    mixer.set_mix_muted(MixId::Monitor, true).unwrap();
    test.wait_for_status(
        "Only others hear sounds: The monitor mix is muted, so you do not hear sounds.",
    );
    test.repair();
    test.wait_for_status(FINE);
    let voice = mixer.config().channels[0].id;
    mixer.set_solo_scope(SoloScope::Both).unwrap();
    mixer.set_solo(voice, true).unwrap();
    test.wait_for_status(
        "Nobody hears sounds: Another channel is on solo in the mixer, so the soundboard is silent.",
    );
    test.repair();
    test.wait_for_status(FINE);

    // The outputs of the mixes.
    let outputs = mixer.config();
    let speakers = deck_audio::DeviceSelection::Id(deck_audio::DeviceId::new("test:speakers"));
    (mixer.select_output(MixId::Microphone, speakers)).unwrap();
    test.wait_for_status(
        "Only you hear sounds: The microphone mix does not go to the virtual microphone.",
    );
    test.repair();
    test.wait_for_status(FINE);
    let gone = deck_audio::DeviceSelection::Id(deck_audio::DeviceId::new("test:gone"));
    (mixer.select_output(MixId::Monitor, gone)).unwrap();
    test.wait_for_status(
        "Only others hear sounds: The output of the monitor mix is not available, so you do not hear \
         sounds.",
    );
    test.repair();
    test.wait_for_status(FINE);
    for mix in [MixId::Microphone, MixId::Monitor] {
        (mixer.select_output(mix, deck_audio::DeviceSelection::None)).unwrap();
    }
    test.wait_for_status(
        "Nobody hears sounds: The microphone mix does not go to the virtual microphone. The monitor \
         mix has no output, so you do not hear sounds.",
    );
    test.repair();
    test.wait_for_status(
        "Only others hear sounds: The monitor mix has no output, so you do not hear sounds.",
    );
    test.repair();
    test.wait_for_status(FINE);
    assert_eq!(mixer.config().microphone, outputs.microphone);
    assert_eq!(mixer.config().monitor, outputs.monitor);
}

/// Whoever is muted is not heard, and sounds are. The desktop goes on showing the mute.
#[gpui_kit::test]
fn a_mute_in_the_system_is_for_the_voice(cx: &mut TestAppContext) {
    let sound = FakeSound::default();
    let mut test = Test::with_mixer(cx, &sound, None);
    test.wait_for_status(FINE);
    let routing = test.app.services.routing.clone();
    let took_over = |_: &mut TestAppContext| sound.is_default_microphone(VIRTUAL);
    settle(test.cx, "the takeover", took_over);
    assert!(test.is_heard(MixId::Microphone), "the voice");

    sound.mute(VIRTUAL, true);
    settle(test.cx, "the way through", |_| {
        sound.lets_sound_through(VIRTUAL) && sound.is_muted("test.microphone")
    });
    assert!(sound.is_muted(VIRTUAL));
    assert!(!test.is_heard(MixId::Microphone), "nobody speaks");
    // It has its own mute, and this is not the one.
    assert!(test.is_heard(MixId::Stream));
    // The page is right to say nothing.
    test.wait_for_status(FINE);

    let long = write(&test.files(), "Long.wav", 20.0);
    let board = (test.pad).library(|library| library.current_board().id.clone());
    let pad = test.pad.import_files(&board, [long]).remove(0).unwrap();
    test.pad.trigger(&pad).unwrap();
    assert!(test.is_heard(MixId::Microphone), "the pad");
    test.pad.stop_all();
    test.wait("silence", |pad| pad.player().voices().is_empty());
    std::thread::sleep(Duration::from_millis(100));
    assert!(!test.is_heard(MixId::Microphone));

    // So is another application that the user has sent there.
    let mixer = test.app.services.audio.mixer().unwrap();
    let channels = mixer.config().channels;
    let music = channels.iter().find(|c| c.name == "Music").unwrap().id;
    mixer
        .set_send_muted(music, MixId::Microphone, false)
        .unwrap();
    assert!(test.is_heard(MixId::Microphone), "the music");
    mixer
        .set_send_muted(music, MixId::Microphone, true)
        .unwrap();

    // A second microphone that is added meanwhile is a voice as well.
    let line = deck_audio::DeviceSelection::Id(deck_audio::DeviceId::new("test:line"));
    let line = ChannelConfig::new("Line", SourceConfig::Device { device: line });
    assert!(line.to_microphone);
    mixer.add_channel(line).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert!(!test.is_heard(MixId::Microphone));

    assert!(!routing.mute_microphone(None).unwrap());
    settle(test.cx, "the end of the mute", |_| {
        !sound.is_muted(VIRTUAL) && !sound.is_muted("test.microphone")
    });
    std::thread::sleep(Duration::from_millis(200));
    assert!(test.is_heard(MixId::Microphone), "the voice again");
}

/// By the setting, or because the system cannot do better.
#[gpui_kit::test]
fn a_mute_that_silences_sounds_is_told_and_ended(cx: &mut TestAppContext) {
    const MUTED: &str = "Only you hear sounds: The microphone is muted in the system, so calls do \
                         not hear sounds.";
    let sound = FakeSound::default();
    let mut test = Test::with_mixer(cx, &sound, None);
    test.wait_for_status(FINE);
    let took_over = |_: &mut TestAppContext| sound.is_default_microphone(VIRTUAL);
    settle(test.cx, "the takeover", took_over);
    let settings = test.app.services.settings.clone();
    settings
        .set_value("routing.sounds_while_muted", false)
        .unwrap();
    sound.mute(VIRTUAL, true);
    test.wait_for_status(MUTED);
    assert!(!sound.lets_sound_through(VIRTUAL));
    // Changing one's mind is enough.
    settings
        .set_value("routing.sounds_while_muted", true)
        .unwrap();
    test.wait_for_status(FINE);
    settle(test.cx, "the way through", |_| {
        sound.lets_sound_through(VIRTUAL)
    });
    settings
        .set_value("routing.sounds_while_muted", false)
        .unwrap();
    test.wait_for_status(MUTED);
    assert!(!sound.lets_sound_through(VIRTUAL));
    test.repair();
    test.wait_for_status(FINE);
    assert!(!sound.is_muted(VIRTUAL));
}

#[gpui_kit::test]
fn a_cable_stays_open_for_sounds_when_the_application_mutes(cx: &mut TestAppContext) {
    let sound = FakeSound::default();
    sound.forbid_sounds_through_mute();
    let mut test = Test::with_mixer(cx, &sound, None);
    test.wait_for_status(FINE);
    let took_over = |_: &mut TestAppContext| sound.is_default_microphone(VIRTUAL);
    settle(test.cx, "the takeover", took_over);
    let routing = test.app.services.routing.clone();
    assert!(routing.mute_microphone(None).unwrap());
    settle(test.cx, "the mute", |_| routing.microphone_mute().is_muted);
    assert!(sound.is_muted("test.microphone") && !sound.is_muted(VIRTUAL));
    std::thread::sleep(Duration::from_millis(200));
    assert!(!test.is_heard(MixId::Microphone));
    test.wait_for_status(FINE);
    assert!(!routing.mute_microphone(None).unwrap());

    // The system has another idea, and stays right.
    sound.mute(VIRTUAL, true);
    test.wait_for_status(
        "Only you hear sounds: The microphone is muted in the system, so calls do not hear sounds.",
    );
    test.repair();
    test.wait_for_status(FINE);
    assert!(!sound.is_muted(VIRTUAL) && !sound.is_muted("test.microphone"));
}

/// Then the user's own microphone is another one, which has nothing to do with it.
#[gpui_kit::test]
fn a_muted_cable_is_opened_without_unmuting_the_user(cx: &mut TestAppContext) {
    let sound = FakeSound::default();
    sound.forbid_sounds_through_mute();
    let mut test = Test::with_mixer(cx, &sound, None);
    test.wait_for_status(FINE);
    let settings = test.app.services.settings.clone();
    settings
        .set_value("routing.system_microphone", false)
        .unwrap();
    settle(test.cx, "the way back", |_| {
        sound.is_default_microphone("test.microphone")
    });
    sound.mute("test.microphone", true);
    sound.mute(VIRTUAL, true);
    test.wait_for_status(
        "Only you hear sounds: The microphone is muted in the system, so calls do not hear sounds.",
    );
    test.repair();
    test.wait_for_status(FINE);
    assert!(!sound.is_muted(VIRTUAL) && sound.is_muted("test.microphone"));
}

/// A shortcut ends the mute of the soundboard, but lets nobody hear it who did not before.
#[gpui_kit::test]
fn the_command_brings_the_soundboard_back_as_it_was(cx: &mut TestAppContext) {
    let mut test = Test::with_mixer(cx, &FakeSound::default(), None);
    test.wait_for_status(FINE);
    let mixer = test.app.services.audio.mixer().unwrap();
    let before = test.channel(SPLIT_KEY);
    for command in ["unmute", "toggle_mute"] {
        let command = Invocation::new(format!("mixer.channel.soundboard.{command}"));
        mixer.set_muted(before.id, true).unwrap();
        test.app.services.commands.invoke(&command).unwrap();
        test.wait_for_status(FINE);
        assert_eq!(test.channel(SPLIT_KEY), before);

        for mix in MixId::ALL {
            mixer.set_send_muted(before.id, mix, true).unwrap();
        }
        test.wait_for_status(
            "Nobody hears sounds: Sounds are not sent to the virtual microphone, so calls do not \
             hear them. The soundboard is muted for you in the mixer.",
        );
        test.app.services.commands.invoke(&command).unwrap();
        test.wait_for_status(
            "Only you hear sounds: Sounds are not sent to the virtual microphone, so calls do not \
             hear them.",
        );
        let channel = test.channel(SPLIT_KEY);
        assert!(!channel.monitor.muted && channel.stream.muted && !channel.to_microphone);
        for mix in MixId::ALL {
            mixer.set_send_muted(before.id, mix, false).unwrap();
        }
        test.wait_for_status(FINE);
    }
}

/// What the version before wrote for somebody whose headphones got the sounds for calls as well: the
/// channel for calls was in the monitor mix, so turning down the one for the user changed nothing.
const HEARD_TWICE: &str = r#"{
    "version": 2,
    "channels": [
        { "id": 1, "name": "Microphone", "color": null, "icon": "mic",
          "source": { "type": "device", "device": "default" },
          "input_gain_db": 0.0002, "muted": false, "solo": false, "linked": false,
          "monitor": { "gain_db": 0.0, "muted": true },
          "stream": { "gain_db": 0.0, "muted": false }, "to_microphone": true },
        { "id": 2, "name": "Soundboard (Me)", "color": null, "icon": "music",
          "source": { "type": "push", "key": "soundboard.monitor" },
          "input_gain_db": 0.0, "muted": false, "solo": false, "linked": false,
          "monitor": { "gain_db": 0.0, "muted": false },
          "stream": { "gain_db": 0.0, "muted": false }, "to_microphone": false },
        { "id": 3, "name": "Soundboard (Microphone)", "color": null, "icon": "music",
          "source": { "type": "push", "key": "soundboard.stream" },
          "input_gain_db": 0.0, "muted": false, "solo": false, "linked": false,
          "monitor": { "gain_db": 0.0, "muted": false },
          "stream": { "gain_db": 0.0, "muted": false }, "to_microphone": true }
    ],
    "next_channel_id": 9,
    "monitor": { "device": "default", "gain_db": 0.0, "muted": false },
    "stream": { "device": { "id": "pulseaudio:rizzy_deck.stream" }, "gain_db": 0.0, "muted": false },
    "microphone": { "device": { "id": "pulseaudio:rizzy_deck.microphone_feed" },
                    "gain_db": 0.0, "muted": false },
    "solo_scope": "monitor"
}"#;

/// The whole way of a pad through the mixer, for each choice of who hears it.
#[gpui_kit::test]
fn a_pad_is_heard_by_whom_it_is_for(cx: &mut TestAppContext) {
    use MixId::{Microphone, Monitor, Stream};
    for saved in [None, Some(HEARD_TWICE)] {
        let mut test = Test::with_mixer(cx, &FakeSound::default(), saved);
        test.wait_for_status(FINE);
        let mixer = test.app.services.audio.mixer().unwrap();
        // The inputs play tones here.
        test.wait("the channels", |_| mixer.config().channels.len() >= 8);
        for channel in mixer.config().channels {
            if !channel.source.is_split() {
                mixer.set_muted(channel.id, true).unwrap();
            }
        }
        let file = write(&test.files(), "Long.wav", 30.0);
        let board = (test.pad).library(|library| library.current_board().id.clone());
        let pad = test.pad.import_files(&board, [file]).remove(0).unwrap();
        // For the user, on the stream and in calls.
        let hear = |test: &mut Test, targets: Targets| {
            (test.pad)
                .edit_library(|library| library.update_sound(&pad, |sound| sound.targets = targets))
                .unwrap();
            test.pad.trigger(&pad).unwrap();
            let heard = [Monitor, Stream, Microphone].map(|mix| test.is_heard(mix));
            test.pad.stop_all();
            test.wait("silence", |pad| pad.player().voices().is_empty());
            std::thread::sleep(Duration::from_millis(100));
            heard
        };
        assert_eq!(hear(&mut test, Targets::Both), [true; 3]);
        assert_eq!(hear(&mut test, Targets::Monitor), [true, false, false]);
        assert_eq!(hear(&mut test, Targets::Microphone), [false, true, true]);

        // The volumes on the page are the whole truth.
        test.set("soundboard.monitor_volume", 0.0);
        assert_eq!(hear(&mut test, Targets::Both), [false, true, true]);
        assert_eq!(hear(&mut test, Targets::Monitor), [false; 3]);
        test.set("soundboard.monitor_volume", 1.0);
        test.set("soundboard.microphone_volume", 0.0);
        assert_eq!(hear(&mut test, Targets::Both), [true, false, false]);
        assert_eq!(hear(&mut test, Targets::Microphone), [false; 3]);
        test.set("soundboard.microphone_volume", 1.0);

        // Each control of the one channel is about its own mix.
        let id = test.channel(SPLIT_KEY).id;
        for (mix, expected) in [
            (Monitor, [false, true, true]),
            (Stream, [true, false, true]),
            (Microphone, [true, true, false]),
        ] {
            mixer.set_send_muted(id, mix, true).unwrap();
            assert_eq!(hear(&mut test, Targets::Both), expected, "{mix:?}");
            mixer.set_send_muted(id, mix, false).unwrap();
        }
        let silent = deck_audio::gain::MIN_DB;
        mixer.set_fader(id, Monitor, silent).unwrap();
        assert_eq!(hear(&mut test, Targets::Both), [false, true, true]);
        mixer.set_fader(id, Monitor, 0.0).unwrap();
        // Calls hear it as loud as the stream.
        mixer.set_fader(id, Stream, silent).unwrap();
        assert_eq!(hear(&mut test, Targets::Both), [true, false, false]);
        mixer.set_fader(id, Stream, 0.0).unwrap();

        // Its effects are for both sides, also when they change.
        let audio = test.app.services.audio.clone();
        let quiet = EffectConfig::from(GainParams { gain_db: -60.0 });
        let target = ChainTarget::Channel(id);
        let added = audio.with_chain(target, |chain| chain.add(quiet)).unwrap();
        added.unwrap();
        assert_eq!(hear(&mut test, Targets::Both), [false; 3]);
        (audio.with_chain(target, |chain| chain.set_enabled(false))).unwrap();
        assert_eq!(hear(&mut test, Targets::Both), [true; 3]);
    }
}

const OF_BOARD: [&str; 8] = [
    "Rename board",
    "Move left",
    "Move right",
    "Pads per row",
    "Add a folder of sounds\u{2026}",
    "Import a board\u{2026}",
    "Export this board\u{2026}",
    "Delete board",
];

#[gpui_kit::test]
fn a_right_click_opens_what_can_be_done_with_a_board(cx: &mut TestAppContext) {
    let mut test = Test::with(cx, &["Horn"]);
    let menus = Menus(test.window);
    test.click("add-board");
    test.wait_to_see("board-name");
    test.type_text("Games");
    test.press(&["enter"]);
    test.wait("the name", |pad| {
        pad.library(|library| library.current_board().name == "Games")
    });
    let tabs: Vec<SharedString> = test.pad.library(|library| {
        let boards = library.boards().iter();
        boards
            .map(|board| format!("board-{}", board.id).into())
            .collect()
    });

    menus.check(test.cx, tabs[0].clone(), &OF_BOARD);
    // It is the open one.
    test.wait_for_names(&["Horn"]);
    menus.check_keys(test.cx, &OF_BOARD);
    test.click("board-menu");
    assert_eq!(menus.items(test.cx), OF_BOARD);
    test.press(&["escape"]);

    menus.take(test.cx, tabs[0].clone(), "Move right");
    test.wait("the move", |pad| pad.boards()[1].name == "Sounds");
    menus.take(test.cx, tabs[1].clone(), "Rename board");
    test.wait_to_see("board-name");
    test.type_text("Quiet");
    test.press(&["enter"]);
    test.wait("the name", |pad| pad.boards()[0].name == "Quiet");
    // Nothing is lost with an empty board, so there is no question.
    menus.take(test.cx, tabs[1].clone(), "Delete board");
    test.wait("the deletion", |pad| pad.boards().len() == 1);
    assert_eq!(test.boards(), ["Sounds"]);
}

#[gpui_kit::test]
fn a_right_click_selects_the_pad_that_it_is_about(cx: &mut TestAppContext) {
    let mut test = Test::with(cx, &["Applause", "Drum", "Horn"]);
    let menus = Menus(test.window);
    let pads = ["Applause", "Drum", "Horn"].map(|name| test.pad_of(name));
    let of_pad = [
        "Play",
        "Edit",
        "Rename",
        "Duplicate",
        "Move left",
        "Move right",
        "Delete",
    ];
    menus.check(test.cx, pads[1].clone(), &of_pad);
    menus.check_keys(test.cx, &of_pad);
    // It is selected.
    test.press(&["e"]);
    assert_eq!(test.edited(), "Drum");
    test.press(&["escape"]);

    menus.take(test.cx, pads[2].clone(), "Play");
    test.wait("a voice", |pad| pad.player().voices().len() == 1);
    menus.right_click(test.cx, pads[2].clone());
    assert_eq!(menus.items(test.cx)[0], "Stop");
    menus.choose(test.cx, "Stop");
    test.wait("silence", |pad| pad.player().voices().is_empty());
    menus.take(test.cx, pads[0].clone(), "Move right");
    test.wait_for_names(&["Drum", "Applause", "Horn"]);
    menus.take(test.cx, pads[2].clone(), "Move left");
    test.wait_for_names(&["Drum", "Horn", "Applause"]);
    // The last one goes no further.
    menus.right_click(test.cx, pads[0].clone());
    menus.choose(test.cx, "Move right");
    test.press(&["escape"]);
    test.wait_for_names(&["Drum", "Horn", "Applause"]);

    menus.take(test.cx, pads[0].clone(), "Edit");
    test.wait_for_page("the panel", |page| page.details().is_some());
    assert_eq!(test.edited(), "Applause");
    test.press(&["escape"]);
    menus.take(test.cx, pads[1].clone(), "Rename");
    test.wait_for_page("the panel", |page| page.details().is_some());
    // The name has the keyboard.
    test.press(&["secondary-a"]);
    test.type_text("Snare");
    test.press(&["enter"]);
    test.wait_for_names(&["Snare", "Horn", "Applause"]);
}

#[gpui_kit::test]
fn a_tag_is_removed_with_a_right_click(cx: &mut TestAppContext) {
    let mut test = Test::with(cx, &["Horn"]);
    let id = test.id("Horn");
    test.pad
        .edit_library(|library| {
            library.update_sound(&id, |sound| {
                sound.tags = vec!["loud".into(), "brass".into()];
            })
        })
        .unwrap();
    let menus = Menus(test.window);
    let pad = test.pad_of("Horn");
    menus.take(test.cx, pad, "Edit");
    test.wait_for_page("the panel", |page| page.details().is_some());
    // So high that the panel does not have to be scrolled.
    let size = gpui_kit::size(gpui_kit::px(1080.0), gpui_kit::px(1800.0));
    test.cx.simulate_window_resize(test.window, size);
    menus.check(test.cx, "tag-entry-brass", &["Remove"]);
    menus.take(test.cx, "tag-entry-loud", "Remove");
    test.wait("the tag", |pad| {
        pad.library(|library| library.sounds().all(|(_, sound)| sound.tags == ["brass"]))
    });
}
