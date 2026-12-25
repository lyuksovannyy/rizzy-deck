//! The soundpad page, used as a person does, over services that touch no device.

use deck_core::command::Invocation;
use deck_core::settings::SettingsStore;
use deck_soundpad::{
    PlayMode, Sound, SoundIcon, SoundId, Soundpad, SoundpadSettings, Target, Targets,
};
use gpui_kit::base::Root;
use gpui_kit::test::{TestEventExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Entity, ExternalPaths, FileDropEvent, MouseButton,
    PlatformInput, SharedString, TestAppContext, Window,
};
use rizzy_deck::mod_key;
use rizzy_deck::pages::soundpad::SoundpadPage;
use rizzy_deck::palette::PaletteView;
use rizzy_deck::services::Request;
use rizzy_deck::services::headless::{Headless, settle};
use std::path::{Path, PathBuf};
use std::time::Duration;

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
    page: Entity<SoundpadPage>,
    window: AnyWindowHandle,
    pad: Soundpad,
    app: Headless,
    folder: tempfile::TempDir,
}

impl<'a> Test<'a> {
    fn new(cx: &'a mut TestAppContext) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        app.install(cx);
        let (page, window) = app.open_page::<SoundpadPage>(cx);
        let pad = app.services.soundpad.pad().unwrap();
        let mut test = Self {
            cx,
            page,
            window,
            pad,
            app,
            folder,
        };
        test.act(|_, _| {});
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
    fn wait(&mut self, what: &str, done: impl Fn(&Soundpad) -> bool) {
        let pad = self.pad.clone();
        settle(self.cx, what, |_| done(&pad));
        self.act(|_, _| {});
    }

    #[track_caller]
    fn wait_for_page(&mut self, what: &str, done: impl Fn(&SoundpadPage) -> bool) {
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
    let id = format!("soundpad:sound.{}", test.id("Drums"));
    assert!(keys.wait_for(|bound| bound.iter().any(|spec| spec.id == id)));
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
    let play = Invocation::with_args("soundpad.play", "Air horn");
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
    let row = format!("soundpad.play.{}", test.id("Air horn"));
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
    let volume = |settings: &SettingsStore| settings.get::<SoundpadSettings>().microphone_volume;
    test.act(|window, cx| {
        let row = window.find("What others hear").bounds();
        // The slider begins behind the icon.
        let place = gpui_kit::point(row.left() + gpui_kit::px(34.0), row.center().y);
        window.drag(place, place, cx);
    });
    let quieter = volume(&settings);
    assert!(quieter < 0.5, "{quieter}");
}

#[gpui_kit::test]
fn everything_is_there_after_a_restart(cx: &mut TestAppContext) {
    let mut test = Test::with(cx, &["A", "B"]);
    test.press(&["alt-right"]);
    test.wait_for_names(&["B", "A"]);
    let Test { app, folder, .. } = test;
    drop(app);
    let app = Headless::start(folder.path()).unwrap();
    let pad = app.services.soundpad.pad().unwrap();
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
    let data = app.services.paths.data_subdir("soundpad").unwrap();
    std::fs::write(data.join("library.json"), "{ nonsense").unwrap();
    app.run(app.backends()).unwrap();
    app.install(cx);
    let (_, window) = app.open_page::<SoundpadPage>(cx);
    let text = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.find("soundpad-missing").label().map(str::to_owned)
        })
        .unwrap();
    assert!(text.unwrap().contains("library.json"));
}
