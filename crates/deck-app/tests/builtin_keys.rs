//! Keys that the windows use themselves: they give way to the shortcuts of the user, and a key that
//! nothing uses changes nothing on the screen. No key reaches the system.

#[path = "support/playing.rs"]
mod playing;

use deck_core::command::Command;
use deck_core::keys::{Key, Modifiers};
use deck_core::shortcut::Shortcut;
use deck_hotkeys::{BindingState, HotkeyStatus};
use deck_macros::{Action, Macro, MacroId};
use deck_recorder::takes::fake::FakeFile;
use gpui_kit::base::Root;
use gpui_kit::test::{ElementSnapshot, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, ElementId, Entity, Focusable as _,
    InteractiveElement as _, IntoElement, KeyDownEvent, Keystroke, MouseButton, MouseMoveEvent,
    Pixels, PlatformInput, Point, Render, ScaledPixels, SharedString, Styled as _, TestAppContext,
    Window, div, point, px, size,
};
use rizzy_deck::clipboard::HistoryView;
use rizzy_deck::emoji::EmojiPicker;
use rizzy_deck::pages::Page;
use rizzy_deck::pages::ai::AiPage;
use rizzy_deck::pages::emoji::{EmojiPage, open_settings};
use rizzy_deck::pages::macros::MacrosPage;
use rizzy_deck::pages::media::MediaPage;
use rizzy_deck::pages::media::player::RecordingPlayer;
use rizzy_deck::pages::mixer::MixerPage;
use rizzy_deck::pages::radial::RadialPage;
use rizzy_deck::pages::recorder::{RecorderPage, Tab as RecorderTab};
use rizzy_deck::pages::shortcuts::ShortcutsPage;
use rizzy_deck::pages::soundboard::SoundboardPage;
use rizzy_deck::palette::PaletteView;
use rizzy_deck::services::headless::{Headless, settle};
use rizzy_deck::services::{OnConflict, PlaybackSettings, Request, ShortcutOwner};
use rizzy_deck::theme::ActiveTokens as _;
use rizzy_deck::{builtin_keys, keys, mod_key};
use std::sync::Arc;
use std::time::Duration;

struct Stage<'a> {
    cx: &'a mut TestAppContext,
    app: Headless,
    window: AnyWindowHandle,
    folder: tempfile::TempDir,
}

impl<'a> Stage<'a> {
    fn new<P: Page>(cx: &'a mut TestAppContext) -> (Self, Entity<P>) {
        Self::with(cx, |_| {})
    }

    fn with<P: Page>(
        cx: &'a mut TestAppContext,
        prepare: impl FnOnce(&Headless),
    ) -> (Self, Entity<P>) {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        prepare(&app);
        app.install(cx);
        let (page, window) = app.open_page::<P>(cx);
        let mut stage = Self {
            cx,
            app,
            window,
            folder,
        };
        stage.act(|window, _| window.activate_window());
        (stage, page)
    }

    /// The soundboard with one sound, whose pad was clicked.
    fn soundboard(cx: &'a mut TestAppContext) -> (Self, Entity<SoundboardPage>) {
        let (mut stage, page) = Self::new::<SoundboardPage>(cx);
        let pad = stage.app.services.soundboard.pad().unwrap();
        let file = stage.folder.path().join("Horn.wav");
        std::fs::write(&file, wav()).unwrap();
        let board = pad.library(|library| library.current_board().id.clone());
        for added in pad.import_files(&board, vec![file]) {
            added.unwrap();
        }
        settle(stage.cx, "the sound", |cx| {
            page.read_with(cx, |page, _| page.sound_names().len() == 1)
        });
        let id = pad.library(|library| library.current_board().sounds[0].id.clone());
        stage.click(format!("sound-{id}"));
        pad.stop_all();
        settle(stage.cx, "silence", |_| pad.player().voices().is_empty());
        // The page hears of it a little later.
        let window = stage.window;
        settle(stage.cx, "the page falling silent", |cx| {
            in_window(cx, window, |window, _| {
                window.find("stop-all").disabled() == Some(true)
            })
        });
        stage.act(|_, _| {});
        (stage, page)
    }

    /// The list of recordings with one of two videos and a mark, whose player is ready and was clicked.
    fn recording(cx: &'a mut TestAppContext) -> (Self, Entity<RecordingPlayer>) {
        let made = playing::Made {
            videos: &[("Left", (1920, 1080)), ("Right", (1280, 720))],
            sounds: &["Music"],
            marks: &[4],
            ..Default::default()
        };
        let (mut stage, page) = Self::with::<MediaPage>(cx, |app| {
            app.media.set_others(FakeFile::video(1920, 1080));
            let settings: deck_recorder::RecorderSettings = app.services.settings.get();
            playing::write(&settings.output_folder().join("one"), 1_000_000, &made);
        });
        let window = stage.window;
        (stage.cx).simulate_window_resize(window, size(px(1080.0), px(900.0)));
        settle(stage.cx, "the first pictures", |cx| {
            in_window(cx, window, |_, _| {});
            let player = page.read_with(cx, |page, _| page.recording_player().cloned());
            player.is_some_and(|player| player.read_with(cx, |player, _| player.has_pictures()))
        });
        let player = page.read_with(stage.cx, |page, _| page.recording_player().cloned());
        // Two clicks on the button leave it as it was, and give the player the keyboard.
        stage.click("mute");
        stage.click("mute");
        (stage, player.unwrap())
    }

    /// The mixer without devices, so that no meter moves, and the strip of the soundboard. A
    /// button of it was clicked twice.
    fn mixer(cx: &'a mut TestAppContext) -> (Self, ElementId) {
        let (mut stage, page) = Self::new::<MixerPage>(cx);
        let audio = stage.app.services.audio.clone();
        settle(stage.cx, "the strips", |cx| {
            page.read_with(cx, |page, cx| page.channels().read(cx).strips().len() >= 2)
                && audio.soundboard_channel().is_some()
        });
        let strip = ElementId::from(("strip", audio.soundboard_channel().unwrap().0));
        for _ in 0..2 {
            stage.act(|window, cx| window.within(strip.clone()).click("monitor-mute", cx));
        }
        (stage, strip)
    }

    /// Whether the soundboard goes to calls.
    fn sends_sounds(&self) -> bool {
        let audio = &self.app.services.audio;
        let id = audio.soundboard_channel().unwrap();
        audio.config().unwrap().channel(id).unwrap().to_microphone
    }

    /// The AI page with one conversation, whose list was clicked.
    fn ai(cx: &'a mut TestAppContext) -> (Self, Entity<AiPage>) {
        let (stage, page, _) = Self::ai_with(cx, "Apples");
        (stage, page)
    }

    /// The same with this title, and the id of its row.
    fn ai_with(cx: &'a mut TestAppContext, title: &str) -> (Self, Entity<AiPage>, SharedString) {
        let mut chat = deck_ai::Conversation::new();
        chat.title = title.into();
        chat.push_user("What about apples?");
        let (mut stage, page) = Self::with::<AiPage>(cx, |app| {
            app.services.ai.conversations().save(&chat).unwrap();
        });
        let hub = stage.cx.update(|cx| rizzy_deck::pages::ai::hub::hub(cx));
        settle(stage.cx, "the list", |cx| {
            hub.read_with(cx, |hub, _| hub.list().len() == 1)
        });
        stage.act(|_, _| {});
        let row = SharedString::from(format!("ai-{}", chat.id));
        stage.click(row.clone());
        settle(stage.cx, "reading it", |cx| {
            hub.read_with(cx, |hub, cx| !hub.current().read(cx).is_loading())
        });
        stage.act(|_, _| {});
        (stage, page, row)
    }

    fn act<T>(&mut self, act: impl FnOnce(&mut Window, &mut App) -> T) -> T {
        in_window(self.cx, self.window, act)
    }

    fn click(&mut self, id: impl Into<SharedString>) {
        let id = id.into();
        self.act(|window, cx| window.click(id, cx));
    }

    fn press(&mut self, keys: &str) {
        self.act(|window, cx| window.press(keys, cx));
    }

    fn shows(&mut self, id: &'static str) -> bool {
        self.act(|window, _| window.try_find(id).is_some())
    }

    fn is_keyboard(&mut self) -> bool {
        self.act(|window, _| window.last_input_was_keyboard())
    }

    /// A shortcut of the user, as a voice or a macro has one.
    fn bind(&mut self, shortcut: &str) -> ShortcutOwner {
        let owner = self.app.services.shortcuts.owner("test");
        let shortcut = keys::parse(shortcut).unwrap();
        owner.register("one", shortcut, "Something else").unwrap();
        self.wait_for_keys(shortcut, true);
        owner
    }

    fn wait_for_keys(&mut self, shortcut: Shortcut, in_force: bool) {
        let shortcuts = self.app.services.shortcuts.clone();
        settle(self.cx, "the news about the keys", |_| {
            shortcuts.is_in_force(shortcut) == in_force
        });
        self.act(|_, _| {});
    }

    fn report(&mut self, change: impl Fn(&mut HotkeyStatus) + Send + 'static) {
        self.app.keys.report(change);
    }

    /// Whether the conversation or the sound is being renamed.
    fn renames(&mut self) -> bool {
        self.shows("ai-title") || self.shows("sound-details")
    }

    fn warning(&mut self, scope: &str) -> Option<String> {
        let scope = SharedString::from(scope.to_owned());
        self.act(|window, _| {
            window.try_find(scope.clone())?;
            let found = window.within(scope).try_find("replaces")?;
            Some(found.label().unwrap_or_default().to_owned())
        })
    }
}

fn in_window<T>(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    act: impl FnOnce(&mut Window, &mut App) -> T,
) -> T {
    let result = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let result = act(window, cx);
            window.render_frame(cx);
            result
        })
        .unwrap();
    cx.run_until_parked();
    result
}

/// A second of a quiet tone.
fn wav() -> Vec<u8> {
    let samples: Vec<u8> = (0..8000_i32)
        .flat_map(|at| (((at % 40) * 100 - 2000) as i16).to_le_bytes())
        .collect();
    let mut file = b"RIFF".to_vec();
    file.extend((36 + samples.len() as u32).to_le_bytes());
    file.extend(b"WAVEfmt ");
    file.extend(16_u32.to_le_bytes());
    for part in [1_u16, 1] {
        file.extend(part.to_le_bytes());
    }
    for part in [8000_u32, 16000] {
        file.extend(part.to_le_bytes());
    }
    for part in [2_u16, 16] {
        file.extend(part.to_le_bytes());
    }
    file.extend(b"data");
    file.extend((samples.len() as u32).to_le_bytes());
    file.extend(samples);
    file
}

const UNUSED: [&str; 6] = ["f1", "f3", "f9", "shift-f4", "alt-f5", "audiomute"];

/// Presses it without a text, which `press` would make up for a media key.
fn press_unused(window: &mut Window, key: &'static str, cx: &mut App) {
    window.dispatch_event(
        PlatformInput::KeyDown(KeyDownEvent {
            keystroke: Keystroke::parse(key).unwrap(),
            is_held: false,
            prefer_character_input: false,
        }),
        cx,
    );
}

/// Everything that says of itself what it is, in the order of the screen.
fn elements(stage: &mut Stage) -> Vec<ElementSnapshot> {
    let ids = [
        "sound-keys",
        "sounds",
        "sound-details",
        "ai-list",
        "ai-title",
        "ai-search",
        "sidebar",
        "clipboard-menu",
        "clipboard-primary",
        "emoji-about",
        "emoji-add",
        "recordings",
        "recording-player",
        "transport",
        "tracks",
        "arrange-bar",
    ];
    stage.act(|window, _| ids.iter().flat_map(|id| window.find_all(*id)).collect())
}

/// Every surface and border that is painted, with its place and color. A focus ring is one.
fn painted(stage: &mut Stage) -> Vec<String> {
    stage.act(|window, _| {
        let quads = window.painted_quads().into_iter();
        let seen = quads.filter(|quad| !quad.bounds.is_empty());
        seen.map(|quad| {
            format!(
                "{:?} {:?} {:?} {:?}",
                quad.bounds, quad.background, quad.border_color, quad.border_widths
            )
        })
        .collect()
    })
}

#[track_caller]
fn same_picture(stage: &mut Stage, before: &[String], why: &str) {
    let now = painted(stage);
    let news: Vec<_> = now.iter().filter(|quad| !before.contains(quad)).collect();
    let gone: Vec<_> = before.iter().filter(|quad| !now.contains(quad)).collect();
    assert!(now == before, "{why}: new {news:#?}, gone {gone:#?}");
}

/// Moves the pointer to the corner of the window, where nothing is.
fn move_away(stage: &mut Stage) {
    stage.act(|window, cx| {
        let to = PlatformInput::MouseMove(MouseMoveEvent {
            position: point(px(1.0), window.viewport_size().height - px(1.0)),
            pressed_button: None,
            modifiers: Default::default(),
        });
        window.dispatch_event(to, cx);
    });
}

/// Moves away for so long that the next tooltip waits again and does not show at once.
fn end_tooltips(stage: &mut Stage) {
    move_away(stage);
    wait(stage, Duration::from_millis(1100));
}

fn wait(stage: &mut Stage, time: Duration) {
    stage.cx.executor().advance_clock(time);
    stage.cx.run_until_parked();
    stage.act(|_, _| {});
}

/// Rests the pointer on something until its tooltip shows, and presses keys that nothing uses.
fn a_tooltip_stays(stage: &mut Stage, id: impl Into<ElementId>) {
    let id = id.into();
    let at = stage.act(|window, _| window.find(id.clone()).bounds().center());
    a_tooltip_stays_at(stage, at, id);
}

fn a_tooltip_stays_at(stage: &mut Stage, position: Point<Pixels>, id: ElementId) {
    end_tooltips(stage);
    stage.act(|window, cx| {
        let to = PlatformInput::MouseMove(MouseMoveEvent {
            position,
            pressed_button: None,
            modifiers: Default::default(),
        });
        window.dispatch_event(to, cx);
    });
    let without = painted(stage).len();
    wait(stage, Duration::from_millis(700));
    // The Kit's come with an animation.
    wait(stage, Duration::from_millis(700));
    let with = painted(stage);
    assert!(with.len() > without, "{id:?} has a tooltip");
    for key in UNUSED {
        // As the system does it: the next frame comes when all of it was handled.
        let window = stage.window;
        (stage.cx)
            .update_window(window, |_, window, cx| press_unused(window, key, cx))
            .unwrap();
        stage.act(|_, _| {});
        same_picture(stage, &with, &format!("{id:?}: {key}"));
        // Nothing takes it away later, either.
        wait(stage, Duration::from_millis(700));
        same_picture(stage, &with, &format!("{id:?}: {key}"));
    }
    move_away(stage);
    wait(stage, Duration::from_millis(400));
    assert!(painted(stage).len() < with.len(), "{id:?}: it is gone");
}

/// Waits for what fades away by itself, such as a scrollbar. That goes by the real time.
fn rest(stage: &mut Stage) {
    let mut before = painted(stage);
    for _ in 0..100 {
        std::thread::sleep(Duration::from_millis(100));
        let now = painted(stage);
        if now == before {
            return;
        }
        before = now;
    }
    panic!("the window does not come to rest");
}

fn unused_keys_change_nothing(stage: &mut Stage) {
    rest(stage);
    assert!(!stage.is_keyboard(), "it was used with the mouse last");
    let before = format!("{:?}", elements(stage));
    let picture = painted(stage);
    for key in UNUSED {
        stage.act(|window, cx| press_unused(window, key, cx));
        assert!(!stage.is_keyboard(), "{key} shows the focus");
        assert_eq!(format!("{:?}", elements(stage)), before, "{key}");
        same_picture(stage, &picture, key);
    }
    // Without a frame between the click and the key, and with the key held down.
    stage.act(|window, cx| {
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: window.mouse_position(),
                pressed_button: None,
                modifiers: Default::default(),
            }),
            cx,
        );
        for _ in 0..3 {
            window.press("f3", cx);
            assert!(!window.last_input_was_keyboard());
        }
    });
    stage.press("tab");
    assert!(stage.is_keyboard(), "Tab shows the focus");
    rest(stage);
    let picture = painted(stage);
    // What shows by now stays.
    for key in UNUSED {
        stage.act(|window, cx| press_unused(window, key, cx));
        assert!(stage.is_keyboard(), "{key} hides the focus");
        same_picture(stage, &picture, key);
    }
}

#[gpui_kit::test]
fn unused_keys_change_nothing_on_the_soundboard(cx: &mut TestAppContext) {
    let (mut stage, _page) = Stage::soundboard(cx);
    assert!(!stage.shows("sound-keys"));
    unused_keys_change_nothing(&mut stage);
}

#[gpui_kit::test]
fn unused_keys_change_nothing_on_the_ai_page(cx: &mut TestAppContext) {
    let (mut stage, _page) = Stage::ai(cx);
    let focused = stage.act(|window, _| window.find("ai-list").focused());
    assert_eq!(focused, Some(true), "it has a ring that could show");
    // The ring is a border in the color of the accent around the whole list.
    let ring = |stage: &mut Stage| {
        stage.act(|window, cx| {
            let list = window.find("ai-list").bounds().scale(window.scale_factor());
            let accent = cx.tokens().accent;
            let mut quads = window.painted_quads().into_iter();
            // Painted on whole pixels.
            let is_around = |quad: Bounds<ScaledPixels>| {
                let apart = [
                    quad.left() - list.left(),
                    quad.top() - list.top(),
                    quad.right() - list.right(),
                    quad.bottom() - list.bottom(),
                ];
                apart.iter().all(|by| by.as_f32().abs() < 2.0)
            };
            quads.any(|quad| is_around(quad.bounds) && quad.border_color == accent)
        })
    };
    assert!(!ring(&mut stage));
    for key in UNUSED {
        stage.act(|window, cx| press_unused(window, key, cx));
        assert!(!ring(&mut stage), "{key}");
    }
    unused_keys_change_nothing(&mut stage);
    let mut presses = 0;
    while !ring(&mut stage) {
        presses += 1;
        assert!(presses < 100, "Tab shows the ring");
        stage.press("tab");
    }
    stage.press("f3");
    assert!(ring(&mut stage), "and it stays");
}

#[gpui_kit::test]
fn unused_keys_change_nothing_on_the_mixer(cx: &mut TestAppContext) {
    let (mut stage, _strip) = Stage::mixer(cx);
    let before = stage.app.services.audio.config().unwrap();
    unused_keys_change_nothing(&mut stage);
    assert_eq!(stage.app.services.audio.config().unwrap(), before);
}

#[gpui_kit::test]
fn unused_keys_leave_a_tooltip_on_the_mixer(cx: &mut TestAppContext) {
    let (mut stage, strip) = Stage::mixer(cx);
    for id in ["to-microphone", "stream-mute", "effects"] {
        let at = stage.act(|window, _| {
            let button = window.within(strip.clone()).find(id);
            button.bounds().center()
        });
        a_tooltip_stays_at(&mut stage, at, id.into());
    }
}

/// Across the buttons of a strip, its own and the Kit's: a tooltip each, at once, and never two.
#[gpui_kit::test]
fn the_tooltips_of_a_strip_follow_the_pointer(cx: &mut TestAppContext) {
    let (mut stage, strip) = Stage::mixer(cx);
    let buttons = ["to-microphone", "stream-mute", "monitor-mute", "effects"];
    let hover = |stage: &mut Stage, id: &'static str| {
        stage.act(|window, cx| {
            let position = window.within(strip.clone()).find(id).bounds().center();
            let to = PlatformInput::MouseMove(MouseMoveEvent {
                position,
                ..Default::default()
            });
            window.dispatch_event(to, cx);
        });
        painted(stage).len()
    };
    // Nothing shows while the pointer passes for the first time.
    let without = buttons.map(|id| hover(&mut stage, id));
    move_away(&mut stage);
    hover(&mut stage, buttons[0]);
    wait(&mut stage, Duration::from_millis(300));
    let tooltip = painted(&mut stage).len() - without[0];
    assert!(tooltip > 0);
    for _ in 0..3 {
        for (id, without) in buttons.iter().zip(without) {
            assert_eq!(hover(&mut stage, id), without + tooltip, "{id}");
        }
    }
}

#[gpui_kit::test]
fn unused_keys_change_nothing_under_output(cx: &mut TestAppContext) {
    let (mut stage, page) = Stage::new::<RecorderPage>(cx);
    page.update(stage.cx, |page, cx| {
        page.open_tab(RecorderTab::Output, cx);
        page.pretend_sounds(Default::default(), cx);
    });
    assert!(stage.shows("audio-codec") && stage.shows("audio-files"));
    let before: deck_recorder::RecorderSettings = stage.app.services.settings.get();
    unused_keys_change_nothing(&mut stage);
    let after: deck_recorder::RecorderSettings = stage.app.services.settings.get();
    assert_eq!(after, before);
}

#[gpui_kit::test]
fn unused_keys_change_nothing_on_the_player(cx: &mut TestAppContext) {
    let (mut stage, player) = Stage::recording(cx);
    let now = |stage: &Stage| {
        player.read_with(stage.cx, |player, _| {
            (
                player.view().clone(),
                player.position(),
                player.is_playing(),
            )
        })
    };
    let before = now(&stage);
    unused_keys_change_nothing(&mut stage);
    // Known keys with other modifiers are unused ones, too.
    for key in [
        "ctrl-m",
        "alt-f",
        "ctrl-1",
        "alt-left",
        "ctrl-space",
        "shift-home",
        "up",
    ] {
        stage.press(key);
        assert_eq!(now(&stage), before, "{key}");
        assert!(!stage.shows("full-screen"), "{key}");
    }
}

#[gpui_kit::test]
fn unused_keys_change_nothing_while_videos_are_arranged(cx: &mut TestAppContext) {
    let (mut stage, player) = Stage::recording(cx);
    stage.act(|_, cx| {
        player.update(cx, |player, cx| {
            player.pick_layout(deck_recorder::takes::LayoutMode::Custom, cx)
        });
    });
    // A click on what is no button gives the player the keyboard.
    stage.click("arrange-hint");
    let before = player.read_with(stage.cx, |player, _| player.placed());
    unused_keys_change_nothing(&mut stage);
    let after = player.read_with(stage.cx, |player, _| player.placed());
    assert_eq!(after, before);
}

#[gpui_kit::test]
fn unused_keys_leave_a_tooltip_on_the_player(cx: &mut TestAppContext) {
    let (mut stage, player) = Stage::recording(cx);
    a_tooltip_stays(&mut stage, ("mark", 0_usize));
    a_tooltip_stays(&mut stage, "play");
    stage.act(|_, cx| {
        player.update(cx, |player, cx| {
            player.pick_layout(deck_recorder::takes::LayoutMode::Custom, cx)
        });
    });
    a_tooltip_stays(&mut stage, "arrange-hint");
}

/// The letters, numbers and arrows of the player can belong to no shortcut, or nobody could type them.
#[gpui_kit::test]
fn the_keys_of_the_player_give_way(cx: &mut TestAppContext) {
    let (mut stage, player) = Stage::recording(cx);
    let has_menu = |stage: &mut Stage| {
        stage.act(|window, _| {
            let mut all = window.elements().into_iter();
            all.any(|element| element.label() == Some("Open file"))
        })
    };
    // With one video on the stage the player opens its menu.
    stage.press("2");
    let owner = stage.bind("Shift+F10");
    stage.press("shift-f10");
    assert!(!has_menu(&mut stage), "the shortcut has the keys");
    stage.press("menu");
    assert!(has_menu(&mut stage), "this is another key");
    stage.press("escape");
    // A row of the list, whose menu the Kit opens.
    stage.act(|window, cx| window.click("header", cx));
    stage.press("shift-f10");
    assert!(!has_menu(&mut stage));
    stage.free(&owner, "Shift+F10");
    stage.press("shift-f10");
    let lists = stage.act(|window, _| {
        let mut all = window.elements().into_iter();
        all.any(|element| element.label() == Some("Show in folder"))
    });
    assert!(lists, "it opens again");
    stage.press("escape");

    // Even if the desktop says that it gave one to a shortcut, it stays.
    let hint = |stage: &mut Stage| stage.cx.update(|cx| builtin_keys::MUTE_PLAYER.hint(cx));
    assert_eq!(hint(&mut stage).as_deref(), Some("M"));
    let owner = stage.app.services.shortcuts.owner("letters");
    for key in builtin_keys::ALL {
        let places = [
            builtin_keys::Where::Recordings,
            builtin_keys::Where::Player,
            builtin_keys::Where::Arranging,
            builtin_keys::Where::Editing,
            builtin_keys::Where::TimelineEdge,
        ];
        // Those with Ctrl and the like are free for a shortcut, and so is F2, as everywhere.
        let is_typed = !key.keys.contains("Mod+") && key.keys != "F2";
        if places.contains(&key.place) && is_typed {
            let taken = owner.register("one", key.shortcut().unwrap(), "Something else");
            assert!(taken.is_err(), "{}", key.keys);
        }
    }
    for key in [
        &builtin_keys::RENAME_VERSION,
        &builtin_keys::SAVE_VERSION,
        &builtin_keys::SAVE_COPY,
        &builtin_keys::UNDO_EDIT,
    ] {
        let is_there = |stage: &mut Stage| stage.cx.update(|cx| key.hint(cx)).is_some();
        assert!(is_there(&mut stage), "{}", key.keys);
        let owner = stage.bind(key.keys);
        assert!(!is_there(&mut stage), "{}", key.keys);
        stage.free(&owner, key.keys);
        assert!(is_there(&mut stage), "{}", key.keys);
    }
    let _owner = stage.bind("F9");
    let m = keys::parse("M").unwrap();
    stage.report(move |status| {
        for binding in &mut status.bindings {
            binding.keys = vec![m];
        }
    });
    stage.wait_for_keys(keys::parse("F9").unwrap(), false);
    stage.act(|window, cx| player.read(cx).focus_handle().focus(window, cx));
    stage.press("m");
    player.update(stage.cx, |player, _| player.save());
    let settings: PlaybackSettings = stage.app.services.settings.get();
    assert!(settings.is_muted);
}

#[gpui_kit::test]
fn the_keys_of_a_strip_give_way(cx: &mut TestAppContext) {
    let (mut stage, _strip) = Stage::mixer(cx);
    let hint =
        |stage: &mut Stage, key: &builtin_keys::BuiltinKey| stage.cx.update(|cx| key.hint(cx));
    let microphone = &builtin_keys::TOGGLE_MICROPHONE;
    assert_eq!(hint(&mut stage, microphone).as_deref(), Some("V"));
    assert!(stage.sends_sounds());
    for other in ["shift-v", "alt-v", "ctrl-v"] {
        stage.press(other);
        assert!(stage.sends_sounds(), "{other} is another key");
    }
    stage.press("v");
    assert!(!stage.sends_sounds());

    // No shortcut has a letter alone, or nobody could type it. So it is never taken away, not even
    // when the desktop says that it gave the letter to a shortcut.
    let v = keys::parse("V").unwrap();
    let owner = stage.app.services.shortcuts.owner("letters");
    assert!(owner.register("v", v, "Something else").is_err());
    let owner = stage.bind("Alt+Left");
    let move_left = &builtin_keys::MOVE_CHANNEL_LEFT;
    assert_eq!(hint(&mut stage, move_left), None);
    assert!(hint(&mut stage, microphone).is_some());
    let names = |stage: &Stage| -> Vec<String> {
        let channels = stage.app.services.audio.config().unwrap().channels;
        channels.into_iter().map(|channel| channel.name).collect()
    };
    let before = names(&stage);
    stage.press("alt-left");
    assert_eq!(names(&stage), before, "the shortcut has the keys");
    stage.free(&owner, "Alt+Left");
    assert!(hint(&mut stage, move_left).is_some());
    stage.press("alt-left");
    assert_ne!(names(&stage), before);

    let _owner = stage.bind("F9");
    stage.report(move |status| {
        for binding in &mut status.bindings {
            binding.keys = vec![v];
        }
    });
    stage.wait_for_keys(keys::parse("F9").unwrap(), false);
    stage.press("v");
    assert!(stage.sends_sounds());
}

#[gpui_kit::test]
fn unused_keys_leave_a_tooltip_on_the_ai_page(cx: &mut TestAppContext) {
    let title = "Which apples are the best for a pie, and which for a cider";
    let (mut stage, _page, row) = Stage::ai_with(cx, title);
    a_tooltip_stays(&mut stage, row.clone());
    a_tooltip_stays(&mut stage, "ai-providers-button");

    // A key with a use takes it away, as the Kit does with the others.
    end_tooltips(&mut stage);
    stage.act(|window, cx| window.hover(row, cx));
    let without = painted(&mut stage);
    wait(&mut stage, Duration::from_millis(700));
    let mut tooltip = painted(&mut stage);
    tooltip.retain(|quad| !without.contains(quad));
    assert!(!tooltip.is_empty());
    stage.press("tab");
    let now = painted(&mut stage);
    assert!(!tooltip.iter().any(|quad| now.contains(quad)), "it is gone");
}

#[gpui_kit::test]
fn unused_keys_leave_a_tooltip_on_the_soundboard(cx: &mut TestAppContext) {
    let (mut stage, _page) = Stage::soundboard(cx);
    stage.press("e");
    move_away(&mut stage);
    for id in ["trim-start", "trim-end"] {
        a_tooltip_stays(&mut stage, id);
    }
}

/// The words about a key go together with it.
#[gpui_kit::test]
fn a_tooltip_of_the_emoji_picker_leaves_out_a_replaced_key(cx: &mut TestAppContext) {
    let (mut stage, _page) = Stage::new::<AiPage>(cx);
    stage
        .app
        .services
        .request(Request::ToggleEmoji(Default::default()));
    settle(stage.cx, "opening the picker", |cx| {
        popup::<EmojiPicker>(cx).is_some()
    });
    let (_, window) = popup::<EmojiPicker>(stage.cx).unwrap();
    let keys = |stage: &mut Stage| {
        in_window(stage.cx, window, |window, cx| {
            window.hover("emoji-pick", cx);
        });
        stage
            .cx
            .executor()
            .advance_clock(Duration::from_millis(700));
        stage.cx.run_until_parked();
        in_window(stage.cx, window, |window, _| {
            window.try_find("tooltip-keys").is_some()
        })
    };
    assert!(keys(&mut stage));
    let owner = stage.bind("Mod+C");
    assert!(!keys(&mut stage), "the shortcut has the keys");
    owner.unregister("one");
    stage.wait_for_keys(keys::parse("Mod+C").unwrap(), false);
    assert!(keys(&mut stage));
}

/// The hint is about the palette, which the command opens as well.
#[gpui_kit::test]
fn a_hint_stays_for_a_command_that_does_the_same(cx: &mut TestAppContext) {
    let (mut stage, _page) = Stage::new::<AiPage>(cx);
    let keys = keys::parse("Mod+K").unwrap();
    let before = painted(&mut stage).len();
    let shortcuts = stage.app.services.shortcuts.clone();
    let palette = "palette.toggle".into();
    let bind = |keys| shortcuts.bind(&palette, keys, OnConflict::Refuse).unwrap();
    bind(Some(keys));
    stage.wait_for_keys(keys, true);
    assert_eq!(painted(&mut stage).len(), before);
    bind(None);
    stage.wait_for_keys(keys, false);
    let _owner = stage.bind("Mod+K");
    assert!(painted(&mut stage).len() < before, "without its caps");
}

#[gpui_kit::test]
fn keys_with_a_use_still_show_the_focus(cx: &mut TestAppContext) {
    let (mut stage, _page) = Stage::soundboard(cx);
    for key in ["right", "home", "x"] {
        stage.act(|window, cx| window.hover("sounds", cx));
        assert!(!stage.is_keyboard());
        stage.press(key);
        assert!(stage.is_keyboard(), "{key}");
        assert!(stage.shows("sound-keys"), "{key}");
    }
}

/// Counts the moves of the mouse that reach it.
struct Listener(usize);

impl Render for Listener {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let count = cx.listener(|this, _: &MouseMoveEvent, _, _| this.0 += 1);
        div().size_full().on_mouse_move(count)
    }
}

/// GPUI goes back to the mouse with a move, which is for the window alone.
#[gpui_kit::test]
fn no_view_hears_of_the_way_back(cx: &mut TestAppContext) {
    let (stage, _page) = Stage::new::<AiPage>(cx);
    let mut view = None;
    let window = stage
        .cx
        .open_window(size(px(300.0), px(200.0)), |window, cx| {
            let listener = cx.new(|_| Listener(0));
            view = Some(listener.clone());
            Root::new(listener, window, cx)
        });
    let view = view.unwrap();
    in_window(stage.cx, window.into(), |window, cx| {
        let position = point(px(50.0), px(40.0));
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: Some(MouseButton::Left),
                modifiers: Default::default(),
            }),
            cx,
        );
        assert_eq!(view.read(cx).0, 1);
        window.press("f3", cx);
        assert!(!window.last_input_was_keyboard());
        assert_eq!(window.mouse_position(), position);
        assert_eq!(view.read(cx).0, 1);
    });
}

fn a_replaced_key_gives_way(stage: &mut Stage) {
    let owner = stage.bind("F2");
    stage.press("f2");
    assert!(!stage.renames(), "the shortcut has the key");
    assert!(!stage.is_keyboard(), "nothing reacts at all");
    // Other modifiers are other keys.
    for (key, is_replaced) in [("f2", true), ("shift-f2", false), ("shift-f10", false)] {
        let key = Keystroke::parse(key).unwrap();
        let found = stage.cx.update(|cx| builtin_keys::is_replaced(&key, cx));
        assert_eq!(found, is_replaced, "{key:?}");
    }

    owner.unregister("one");
    stage.wait_for_keys("F2".parse().unwrap(), false);
}

#[gpui_kit::test]
fn a_replaced_key_gives_way_to_a_raw_handler_too(cx: &mut TestAppContext) {
    let (mut stage, page) = Stage::soundboard(cx);
    a_replaced_key_gives_way(&mut stage);
    let pad = stage.app.services.soundboard.pad().unwrap();
    let id = pad.library(|library| library.current_board().sounds[0].id.clone());
    stage.click(format!("sound-{id}"));
    stage.press("f2");
    let is_open = page.read_with(stage.cx, |page, _| page.details().is_some());
    assert!(is_open, "it renames again");
}

#[gpui_kit::test]
fn a_replaced_key_gives_way_in_the_chats(cx: &mut TestAppContext) {
    let (mut stage, _page) = Stage::ai(cx);
    a_replaced_key_gives_way(&mut stage);
    stage.click("ai-list");
    stage.press("f2");
    assert!(stage.renames(), "it renames again");
}

#[gpui_kit::test]
fn a_key_counts_only_while_the_shortcut_works(cx: &mut TestAppContext) {
    let (mut stage, _page) = Stage::ai(cx);
    let _owner = stage.bind("F2");
    let [f2, f9] = ["F2", "F9"].map(|keys| keys.parse::<Shortcut>().unwrap());
    let set = |state: BindingState, effective: Option<Shortcut>| {
        move |status: &mut HotkeyStatus| {
            for binding in &mut status.bindings {
                if binding.id == "test:one" {
                    binding.state = state;
                    binding.keys = effective.into_iter().collect();
                }
            }
        }
    };
    for state in [BindingState::Failed, BindingState::WaitingForUser] {
        stage.report(set(state, None));
        stage.wait_for_keys(f2, false);
        stage.press("f2");
        assert!(stage.renames(), "{state:?}");
        stage.press("escape");
        assert!(!stage.renames());
        stage.report(set(BindingState::Active, None));
        stage.wait_for_keys(f2, true);
    }
    // The user gave it another key in the settings of the desktop.
    stage.report(set(BindingState::Active, Some(f9)));
    stage.wait_for_keys(f9, true);
    let is_replaced =
        |stage: &mut Stage, keys| stage.cx.update(|cx| builtin_keys::has_shortcut(keys, cx));
    assert!(is_replaced(&mut stage, f9) && !is_replaced(&mut stage, f2));
    stage.press("f2");
    assert!(stage.renames());
}

fn popup<V: 'static + Render>(cx: &mut TestAppContext) -> Option<(Entity<V>, AnyWindowHandle)> {
    cx.windows().into_iter().find_map(|window| {
        let root = window.downcast::<Root>()?;
        let view = root.read_with(cx, |root, _| root.view().clone()).ok()?;
        Some((view.downcast::<V>().ok()?, window))
    })
}

/// The popups read their keys before the key bindings, and must look for themselves.
#[gpui_kit::test]
fn the_clipboard_popup_gives_way(cx: &mut TestAppContext) {
    let (mut stage, _page) = Stage::new::<AiPage>(cx);
    let engine = stage.app.services.clipboard.engine().unwrap();
    let text = deck_clipboard::content::Content::text("apples");
    engine.add(text, None).unwrap();
    let owner = stage.bind("Mod+P");
    stage.app.services.request(Request::ToggleClipboard);
    settle(stage.cx, "opening the popup", |cx| {
        popup::<HistoryView>(cx)
            .is_some_and(|(view, _)| view.read_with(cx, |view, _| !view.list().rows().is_empty()))
    });
    let (_, window) = popup::<HistoryView>(stage.cx).unwrap();
    let pinned = || engine.snapshot().pinned.len();
    in_window(stage.cx, window, |window, cx| {
        window.press(mod_key!("p"), cx);
    });
    // Also while the actions are open.
    for keys in [mod_key!("k"), mod_key!("p"), "escape"] {
        in_window(stage.cx, window, |window, cx| window.press(keys, cx));
    }
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(pinned(), 0);

    owner.unregister("one");
    let shortcuts = stage.app.services.shortcuts.clone();
    settle(stage.cx, "giving the keys back", |_| {
        !shortcuts.is_in_force(keys::parse("Mod+P").unwrap())
    });
    in_window(stage.cx, window, |window, cx| {
        window.press(mod_key!("p"), cx);
    });
    settle(stage.cx, "pinning", |_| pinned() == 1);
}

impl Stage<'_> {
    /// Opens the popup of the clipboard history, and goes on in its window.
    fn open_clipboard(&mut self) -> Entity<HistoryView> {
        self.app.services.request(Request::ToggleClipboard);
        settle(self.cx, "opening the popup", |cx| {
            popup::<HistoryView>(cx).is_some_and(|(view, _)| {
                view.read_with(cx, |view, _| !view.list().rows().is_empty())
            })
        });
        let (view, window) = popup::<HistoryView>(self.cx).unwrap();
        self.window = window;
        self.act(|_, _| {});
        view
    }

    /// The same for the emoji picker.
    fn open_emojis(&mut self) -> Entity<EmojiPicker> {
        (self.app.services).request(Request::ToggleEmoji(Default::default()));
        settle(self.cx, "opening the picker", |cx| {
            popup::<EmojiPicker>(cx).is_some()
        });
        let (picker, window) = popup::<EmojiPicker>(self.cx).unwrap();
        self.window = window;
        self.act(|_, _| {});
        picker
    }

    fn free(&mut self, owner: &ShortcutOwner, shortcut: &str) {
        owner.unregister("one");
        self.wait_for_keys(keys::parse(shortcut).unwrap(), false);
    }

    /// How many surfaces are painted within an element. Each keycap is one.
    fn surfaces(&mut self, id: impl Into<ElementId>) -> usize {
        let id = id.into();
        self.act(|window, _| {
            let around = window.find(id).bounds().scale(window.scale_factor());
            let quads = window.painted_quads().into_iter();
            quads
                .filter(|quad| !quad.bounds.is_empty() && around.contains(&quad.bounds.center()))
                .count()
        })
    }
}

fn copies(stage: &Stage, text: &str) {
    use deck_clipboard::content::{Content, KDE_SECRET};
    let engine = stage.app.services.clipboard.engine().unwrap();
    let secret = Content::text(text).with(KDE_SECRET, *b"secret");
    engine.add(secret, None).unwrap();
}

/// The place of an action in the open list of actions.
fn action(stage: &mut Stage, title: &str) -> Option<usize> {
    stage.act(|window, _| {
        (0..20).find(|index| {
            let row = window.try_find(("clipboard-action", *index));
            row.is_some_and(|row| row.label() == Some(title))
        })
    })
}

#[gpui_kit::test]
fn showing_a_password_gives_way(cx: &mut TestAppContext) {
    let (mut stage, _page) = Stage::new::<AiPage>(cx);
    copies(&stage, "hunter2");
    let view = stage.open_clipboard();
    let is_shown = |stage: &mut Stage| {
        let texts = view.read_with(stage.cx, |view, _| view.readable());
        texts.iter().any(|text| text.contains("hunter2"))
    };
    let right_click = |stage: &mut Stage| {
        stage.act(|window, cx| window.right_click(("entry", 0_usize), cx));
        assert!(stage.shows("clipboard-menu"));
    };
    // Whether the row has room for keys.
    let hint = |stage: &mut Stage, title: &str| {
        let place = action(stage, title).unwrap_or_else(|| panic!("no {title}"));
        stage.act(|window, _| {
            let row = window.within(("clipboard-action", place));
            row.find("trailing").bounds().size.width > px(0.0)
        })
    };
    right_click(&mut stage);
    assert!(hint(&mut stage, "Show"));
    stage.press("escape");

    let owner = stage.bind("Mod+R");
    stage.press(mod_key!("r"));
    assert!(!is_shown(&mut stage), "the shortcut has the keys");
    right_click(&mut stage);
    assert!(!hint(&mut stage, "Show"), "without its keys");
    stage.press(mod_key!("r"));
    assert!(!is_shown(&mut stage));
    assert!(stage.shows("clipboard-menu"), "nothing reacts");
    // The action itself is still there.
    let place = action(&mut stage, "Show").unwrap();
    stage.act(|window, cx| window.click(("clipboard-action", place), cx));
    assert!(is_shown(&mut stage));
    stage.press(mod_key!("r"));
    assert!(is_shown(&mut stage), "hiding gives way, too");
    right_click(&mut stage);
    assert!(!hint(&mut stage, "Hide"));
    stage.press("escape");

    stage.free(&owner, "Mod+R");
    right_click(&mut stage);
    assert!(hint(&mut stage, "Hide"));
    stage.press(mod_key!("r"));
    assert!(!is_shown(&mut stage));
    stage.press(mod_key!("r"));
    assert!(is_shown(&mut stage));
}

#[gpui_kit::test]
fn the_number_of_an_entry_goes_with_its_keys(cx: &mut TestAppContext) {
    let (mut stage, _page) = Stage::new::<AiPage>(cx);
    copies(&stage, "hunter2");
    stage.open_clipboard();
    let with_number = stage.surfaces(("entry", 0_usize));
    let owner = stage.bind("Mod+1");
    assert!(stage.surfaces(("entry", 0_usize)) < with_number);
    stage.press(mod_key!("1"));
    assert!(
        popup::<HistoryView>(stage.cx).is_some(),
        "nothing is picked"
    );
    stage.free(&owner, "Mod+1");
    assert_eq!(stage.surfaces(("entry", 0_usize)), with_number);
}

#[gpui_kit::test]
fn unused_keys_change_nothing_in_the_clipboard_popup(cx: &mut TestAppContext) {
    let (mut stage, _page) = Stage::new::<AiPage>(cx);
    copies(&stage, "hunter2");
    let view = stage.open_clipboard();
    stage.act(|window, cx| window.hover(("entry", 0_usize), cx));
    unused_keys_change_nothing(&mut stage);
    // Nor in the actions, from the button and from a right click. What is painted of the latter is
    // not among the surfaces that GPUI tells of.
    for from_button in [true, false] {
        stage.act(|window, cx| match from_button {
            true => window.click("clipboard-actions", cx),
            false => window.right_click(("entry", 0_usize), cx),
        });
        assert!(stage.shows("clipboard-menu"));
        rest(&mut stage);
        let before = format!("{:?}", elements(&mut stage));
        let picture = painted(&mut stage);
        for key in UNUSED {
            stage.act(|window, cx| press_unused(window, key, cx));
            assert!(!stage.is_keyboard(), "{key} shows the focus");
            assert_eq!(format!("{:?}", elements(&mut stage)), before, "{key}");
            same_picture(&mut stage, &picture, key);
        }
        stage.press("escape");
        assert!(!stage.shows("clipboard-menu"));
    }
    let texts = view.read_with(stage.cx, |view, _| view.readable());
    assert!(!texts.iter().any(|text| text.contains("hunter2")));
}

#[gpui_kit::test]
fn unused_keys_change_nothing_in_the_emoji_picker(cx: &mut TestAppContext) {
    let (mut stage, _page) = Stage::new::<AiPage>(cx);
    let picker = stage.open_emojis();
    let now = |stage: &mut Stage| {
        picker.read_with(stage.cx, |picker, _| {
            (picker.current_category(), picker.selected_place())
        })
    };
    let first = now(&mut stage);
    stage.act(|window, cx| window.hover("emoji-pick", cx));
    // It ends with Tab, which has a use here.
    unused_keys_change_nothing(&mut stage);
    let second = now(&mut stage);
    assert_ne!(second.0, first.0, "Tab goes to the next category");
    stage.press("shift-tab");
    assert_eq!(now(&mut stage), first);
}

#[gpui_kit::test]
fn unused_keys_leave_a_tooltip_of_the_emoji_picker(cx: &mut TestAppContext) {
    let (mut stage, _page) = Stage::new::<AiPage>(cx);
    stage.open_emojis();
    a_tooltip_stays(&mut stage, "emoji-next-category");
    a_tooltip_stays(&mut stage, "emoji-category-people");
}

/// Tab does nothing in the results, so the tooltips of the categories do not name it there.
#[gpui_kit::test]
fn a_category_names_tab_only_without_a_query(cx: &mut TestAppContext) {
    let (mut stage, _page) = Stage::new::<AiPage>(cx);
    let picker = stage.open_emojis();
    for (query, is_named) in [("", true), ("heart", false), ("", true)] {
        stage.act(|window, cx| {
            picker.update(cx, |picker, cx| picker.set_query(query, window, cx));
        });
        end_tooltips(&mut stage);
        assert!(!stage.shows("tooltip-keys"));
        rest(&mut stage);
        stage.act(|window, cx| window.hover("emoji-category-people", cx));
        let without = painted(&mut stage).len();
        wait(&mut stage, Duration::from_millis(700));
        assert!(
            painted(&mut stage).len() > without,
            "{query:?}: it has a tooltip"
        );
        assert_eq!(stage.shows("tooltip-keys"), is_named, "{query:?}");
    }
}

#[gpui_kit::test]
fn the_parts_of_the_emoji_picker_give_way(cx: &mut TestAppContext) {
    let (mut stage, _page) = Stage::new::<AiPage>(cx);
    let picker = stage.open_emojis();
    let is_typing = |stage: &mut Stage| {
        let picker = picker.clone();
        stage.act(move |window, cx| picker.focus_handle(cx).is_focused(window))
    };
    assert!(is_typing(&mut stage));
    let owner = stage.bind("F6");
    stage.press("f6");
    assert!(is_typing(&mut stage), "the shortcut has the key");
    stage.press("shift-f6");
    assert!(!is_typing(&mut stage), "this is another one");
    // Tab is still for the categories.
    let category = |stage: &mut Stage| picker.read_with(stage.cx, |it, _| it.current_category());
    let before = category(&mut stage);
    stage.press("tab");
    assert_ne!(category(&mut stage), before);
    stage.free(&owner, "F6");
    stage.press("f6");
    assert!(is_typing(&mut stage), "around the end");
    stage.press("f6");
    assert!(!is_typing(&mut stage));
}

#[gpui_kit::test]
fn the_page_lists_the_keys_of_the_emoji_picker(cx: &mut TestAppContext) {
    let (mut stage, _page) = Stage::new::<EmojiPage>(cx);
    stage.cx.update(open_settings);
    let window = stage.window;
    settle(stage.cx, "showing the settings", |cx| {
        in_window(cx, window, |window, _| {
            window.try_find("emoji-options").is_some() || window.try_find("row-F6").is_some()
        })
    });
    for row in ["row-Tab", "row-Shift+Tab", "row-F6", "row-Shift+F6"] {
        assert!(stage.shows(row), "{row}");
    }
    let owner = stage.bind("F6");
    assert!(!stage.shows("row-F6"));
    assert!(stage.shows("row-Shift+F6") && stage.shows("row-Tab"));
    stage.free(&owner, "F6");
    assert!(stage.shows("row-F6"));
}

#[gpui_kit::test]
fn the_palette_gives_way(cx: &mut TestAppContext) {
    let (mut stage, _page) = Stage::new::<AiPage>(cx);
    let owner = stage.bind("Mod+D");
    stage.app.services.request(Request::ShowPalette);
    settle(stage.cx, "opening the palette", |cx| {
        popup::<PaletteView>(cx).is_some()
    });
    let (_, window) = popup::<PaletteView>(stage.cx).unwrap();
    in_window(stage.cx, window, |window, cx| {
        window.input("Quit Rizzy", cx);
    });
    settle(stage.cx, "finding the command", |cx| {
        in_window(cx, window, |window, _| {
            window.try_find("palette-actions").is_some()
        })
    });
    let details = |cx: &mut TestAppContext| {
        in_window(cx, window, |window, _| window.try_find("details").is_some())
    };
    in_window(stage.cx, window, |window, cx| {
        window.press(mod_key!("d"), cx);
    });
    assert!(!details(stage.cx), "the shortcut has the keys");
    owner.unregister("one");
    let shortcuts = stage.app.services.shortcuts.clone();
    settle(stage.cx, "giving the keys back", |_| {
        !shortcuts.is_in_force(keys::parse("Mod+D").unwrap())
    });
    in_window(stage.cx, window, |window, cx| {
        window.press(mod_key!("d"), cx);
    });
    assert!(details(stage.cx), "the details open again");
}

#[gpui_kit::test]
fn the_recorder_knows_its_keys_with_their_modifiers(cx: &mut TestAppContext) {
    let (mut stage, _page) = Stage::new::<RecorderPage>(cx);
    stage.act(|window, cx| window.click("scenes", cx));
    for keys in ["ctrl-f2", "shift-f2"] {
        stage.press(keys);
        assert!(!stage.shows("scene-name"), "{keys}");
    }
    stage.press("f2");
    assert!(stage.shows("scene-name"));
}

const F2: &str = "In this app F2 was for Rename (Mixer, AI, Soundboard, Recorder, Media, viewer). Remove \
                  this shortcut or choose other keys to get it back.";

#[gpui_kit::test]
fn the_list_of_shortcuts_says_what_is_replaced(cx: &mut TestAppContext) {
    let (mut stage, _page) = Stage::new::<ShortcutsPage>(cx);
    let mut command = Command::new("aaa.one", "First").with_category("AAA");
    command.default_shortcut = "F2".parse().ok();
    let commands = &stage.app.services.commands;
    commands.register(command, Arc::new(|_: &_| Ok(())));
    stage.wait_for_keys("F2".parse().unwrap(), true);
    let row = "command-aaa.one";
    settle(stage.cx, "the row", |cx| {
        in_window(cx, stage.window, |window, _| {
            window.try_find(row).is_some()
                && window.within(row).try_find("replaces").is_some()
                && window.within(row).try_find("note").is_some()
        })
    });
    assert_eq!(stage.warning(row).as_deref(), Some(F2));
    let note = stage.act(|window, _| {
        let note = window.within(row).find("note");
        note.label().unwrap_or_default().to_owned()
    });
    assert_eq!(note, "Active", "how it is doing stays");

    // While keys are chosen, it says nothing. A key that is replaced can be recorded again.
    stage.act(|window, cx| window.within(row).click("record", cx));
    assert_eq!(stage.warning(row), None);
    let keys = stage.app.keys.clone();
    settle(stage.cx, "the recording", |_| {
        keys.finish_capture(Ok("Ctrl+Alt+F7".parse().unwrap()))
    });
    stage.wait_for_keys("Ctrl+Alt+F7".parse().unwrap(), true);
    assert_eq!(stage.warning(row), None, "nothing is lost any more");

    let owner = stage.app.services.shortcuts.owner("voices");
    owner
        .register("robot", "F2".parse().unwrap(), "Robot voice")
        .unwrap();
    stage.wait_for_keys("F2".parse().unwrap(), true);
    let row = "owned-voices-robot";
    settle(stage.cx, "the voice", |cx| {
        in_window(cx, stage.window, |window, _| window.try_find(row).is_some())
    });
    assert_eq!(stage.warning(row).as_deref(), Some(F2));
}

fn makro(shortcut: &str) -> Macro {
    let mut makro = Macro::new("one");
    makro.id = MacroId::new("one");
    makro.trigger.shortcut = keys::parse(shortcut);
    makro.press = vec![Action::KeyTap {
        key: Key::F13,
        modifiers: Modifiers::NONE,
        hold_ms: None,
    }];
    makro
}

#[gpui_kit::test]
fn a_macro_says_what_it_replaces_and_the_keys_leave_the_list(cx: &mut TestAppContext) {
    let (mut stage, page) = Stage::new::<MacrosPage>(cx);
    stage.app.services.macros.save(makro("Mod+D")).unwrap();
    stage.wait_for_keys(keys::parse("Mod+D").unwrap(), true);
    settle(stage.cx, "the list", |cx| {
        page.read_with(cx, |page, _| page.macros().len() == 1)
    });
    page.update(stage.cx, |_, cx| cx.notify());
    let window = stage.window;
    stage
        .cx
        .update_window(window, |_, window, cx| {
            page.update(cx, |page, cx| page.open(&MacroId::new("one"), window, cx));
        })
        .unwrap();
    stage.click("trigger-summary");
    let warning = stage.act(|window, _| {
        let found = window.try_find("replaces");
        found.map(|found| found.label().unwrap_or_default().to_owned())
    });
    let warning = warning.expect("the editor warns");
    assert!(
        warning.contains(
            "Duplicate (Macros, Recorder, Media, viewer, Settings) and Show details (command \
             palette)"
        ),
        "{warning}"
    );

    // A replaced key can still be recorded. Without the system's help the window reads it.
    stage.app.keys.hide_keyboard();
    let shortcuts = stage.app.services.shortcuts.clone();
    settle(stage.cx, "the news", |_| !shortcuts.can_capture());
    stage.act(|window, cx| {
        window.click("record", cx);
        window.press(mod_key!("d"), cx);
    });
    assert_eq!(page.read_with(stage.cx, |page, _| page.macros().len()), 1);
    stage.click("record");
    stage.press("f2");
    stage.wait_for_keys("F2".parse().unwrap(), true);
    let label = stage.act(|window, _| {
        let found = window.find("replaces");
        found.label().unwrap_or_default().to_owned()
    });
    assert_eq!(label, F2);

    // The list of the keys follows.
    let lists = |stage: &mut Stage| {
        stage.act(|window, _| {
            let list = window.within("keys-of-actions").try_find("Duplicate");
            list.is_some()
        })
    };
    stage.click("keys-hint");
    assert!(lists(&mut stage));
    let owner = stage.bind("Mod+D");
    assert!(!lists(&mut stage));
    owner.unregister("one");
    stage.wait_for_keys(keys::parse("Mod+D").unwrap(), false);
    assert!(lists(&mut stage));
}

#[gpui_kit::test]
fn a_sound_says_what_it_replaces(cx: &mut TestAppContext) {
    let (mut stage, _page) = Stage::soundboard(cx);
    let pad = stage.app.services.soundboard.pad().unwrap();
    let id = pad.library(|library| library.current_board().sounds[0].id.clone());
    stage.press("e");
    assert_eq!(stage.warning("sound-details"), None);
    pad.edit_library(|library| {
        library.update_sound(&id, |sound| sound.shortcut = "F2".parse().ok())
    })
    .unwrap();
    stage.wait_for_keys("F2".parse().unwrap(), true);
    assert_eq!(stage.warning("sound-details").as_deref(), Some(F2));
}

#[gpui_kit::test]
fn a_radial_menu_says_what_it_replaces(cx: &mut TestAppContext) {
    let (mut stage, _page) = Stage::new::<RadialPage>(cx);
    let store = stage.app.services.radial.store().unwrap();
    store
        .edit(|library| {
            let mut menu = deck_radial::RadialMenu::new("Main");
            menu.shortcut = "F2".parse().ok();
            library.add_menu(menu)
        })
        .unwrap();
    stage.wait_for_keys("F2".parse().unwrap(), true);
    let window = stage.window;
    settle(stage.cx, "the menu", |cx| {
        in_window(cx, window, |window, _| {
            window.try_find(("menu", 0_usize)).is_some()
        })
    });
    stage.act(|window, cx| window.click(("menu", 0_usize), cx));
    let label = stage.act(|window, _| {
        let found = window.find("replaces");
        found.label().unwrap_or_default().to_owned()
    });
    assert_eq!(label, F2);
}

/// A shortcut for what the key does anyway takes nothing away, but the key acts only once.
#[gpui_kit::test]
fn a_command_that_does_the_same_replaces_nothing(cx: &mut TestAppContext) {
    let (mut stage, _page) = Stage::new::<ShortcutsPage>(cx);
    let mark = "recorder.mark".into();
    let keys = keys::parse("Mod+B").unwrap();
    let shortcuts = stage.app.services.shortcuts.clone();
    shortcuts
        .bind(&mark, Some(keys), OnConflict::Refuse)
        .unwrap();
    stage.wait_for_keys(keys, true);
    assert_eq!(stage.warning("command-recorder.mark"), None);
}

/// Handlers that read the keys themselves are not in the keymap; the tests above press those.
#[gpui_kit::test]
fn every_key_binding_is_in_the_list(cx: &mut TestAppContext) {
    let (stage, _page) = Stage::new::<AiPage>(cx);
    // Moving in a list, and what every text field does with these.
    let moves = ["Ctrl+N", "Ctrl+P", "Mod+Home", "Mod+End"].map(keys::parse);
    let missing: Vec<String> = stage.cx.update(|cx| {
        let bindings = cx.key_bindings();
        let bindings = bindings.borrow();
        let ours = bindings.bindings().filter(|binding| {
            let name = binding.action().name();
            // The Kit and Native Shell have namespaces of their own.
            let space = name.split("::").next();
            space.is_some_and(|space| OURS.contains(&space))
        });
        ours.filter_map(|binding| {
            let [stroke] = binding.keystrokes() else {
                return None;
            };
            let keys = keys::shortcut_of(stroke.inner())?;
            let is_known = keys.is_valid_global().is_err()
                || moves.contains(&Some(keys))
                || (builtin_keys::ALL.iter()).any(|key| key.shortcut() == Some(keys));
            (!is_known).then(|| format!("{keys}: {}", binding.action().name()))
        })
        .collect()
    });
    assert_eq!(missing, Vec::<String>::new());
}

const OURS: [&str; 18] = [
    "ai",
    "ai_answer",
    "ai_composer",
    "ai_list",
    "ai_picker",
    "clipboard_history",
    "emoji",
    "extensions",
    "macros",
    "main_window",
    "menu",
    "palette",
    "picker",
    "recorder",
    "scan",
    "settings",
    "shortcuts",
    "soundboard",
];
