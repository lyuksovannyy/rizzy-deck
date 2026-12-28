//! The editor of music providers in the settings, with clicks and keys in a window that is laid out but not
//! shown. No address is opened: a fake takes them.

#[path = "support/menu.rs"]
mod menu;

use deck_songs::{MusicProvider, SongSettings};
use gpui_kit::base::Root;
use gpui_kit::test::{TestEventExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, ElementId, MouseButton, SharedString, TestAppContext,
    Window, px, size,
};
use menu::Menus;
use rizzy_deck::mod_key;
use rizzy_deck::pages::Page as _;
use rizzy_deck::pages::settings::SettingsPage;
use rizzy_deck::services::headless::{Headless, settle};

const BUILT_IN: [&str; 11] = [
    "spotify",
    "soundcloud",
    "youtube-music",
    "youtube",
    "apple-music",
    "deezer",
    "tidal",
    "bandcamp",
    "amazon-music",
    "yandex-music",
    "genius",
];
const RADIO: &str = "https://example.com/find?q={query}";

struct Stand {
    app: Headless,
    window: AnyWindowHandle,
    _folder: tempfile::TempDir,
}

fn row(id: &str) -> ElementId {
    SharedString::from(format!("provider-{id}")).into()
}

fn entry(id: &str) -> ElementId {
    SharedString::from(format!("provider-row-{id}")).into()
}

impl Stand {
    fn new(cx: &mut TestAppContext) -> Self {
        Self::with(cx, 1200.0, |_| {})
    }

    /// The section of songs in a window of this height.
    fn with(cx: &mut TestAppContext, height: f32, prepare: impl FnOnce(&mut SongSettings)) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        app.services.settings.update(prepare).unwrap();
        app.install(cx);
        let window = cx.open_window(size(px(1000.0), px(height)), |window, cx| {
            let page = cx.new(|cx| SettingsPage::new(window, cx));
            page.update(cx, |page, cx| page.show_section("songs", window, cx));
            Root::new(page, window, cx)
        });
        cx.run_until_parked();
        Self {
            app,
            window: window.into(),
            _folder: folder,
        }
    }

    fn act<T>(&self, cx: &mut TestAppContext, f: impl FnOnce(&mut Window, &mut App) -> T) -> T {
        let result = cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                let result = f(window, cx);
                window.render_frame(cx);
                result
            })
            .unwrap();
        cx.run_until_parked();
        result
    }

    fn click(&self, cx: &mut TestAppContext, id: impl Into<ElementId>) {
        self.act(cx, |window, cx| window.click(id, cx));
    }

    fn press(&self, cx: &mut TestAppContext, key: &str) {
        self.act(cx, |window, cx| window.press(key, cx));
    }

    fn type_text(&self, cx: &mut TestAppContext, text: &str) {
        self.act(cx, |window, cx| window.input(text, cx));
    }

    /// Types this in place of what is in the field.
    fn fill(&self, cx: &mut TestAppContext, field: &'static str, text: &str) {
        self.click(cx, field);
        self.press(cx, mod_key!("a"));
        self.press(cx, "backspace");
        self.type_text(cx, text);
    }

    fn shows(&self, cx: &mut TestAppContext, text: &str) -> bool {
        // What another view changed shows with the frame after the next.
        self.act(cx, |_, _| {});
        self.act(cx, |window, _| {
            let mut all = gpui_kit::base::test_support::snapshots(window).into_iter();
            all.any(|element| element.label().is_some_and(|label| label.contains(text)))
        })
    }

    fn has(&self, cx: &mut TestAppContext, id: impl Into<ElementId>) -> bool {
        self.act(cx, |window, _| window.try_find(id).is_some())
    }

    fn is_focused(&self, cx: &mut TestAppContext, id: &str) -> bool {
        self.act(cx, |window, _| {
            let found = window.try_find(row(id));
            found.and_then(|found| found.focused()) == Some(true)
        })
    }

    fn songs(&self) -> SongSettings {
        self.app.services.settings.get()
    }

    fn ids(&self) -> Vec<String> {
        let listed = self.songs().listed().into_iter();
        listed.map(|listed| listed.provider.id).collect()
    }

    fn is_on(&self, id: &str) -> bool {
        let mut listed = self.songs().listed().into_iter();
        listed.find(|it| it.provider.id == id).unwrap().is_on
    }

    /// Adds one through the form.
    fn add(&self, cx: &mut TestAppContext, name: &str, address: &str) {
        self.click(cx, "add-provider");
        self.type_text(cx, name);
        self.fill(cx, "provider-address", address);
        self.press(cx, "enter");
    }
}

#[gpui_kit::test]
fn a_provider_of_ones_own_is_added_checked_and_changed(cx: &mut TestAppContext) {
    let stand = Stand::new(cx);
    assert_eq!(stand.ids(), BUILT_IN);
    stand.click(cx, "add-provider");
    // The form has the keyboard, and the keys of the list are letters in it.
    stand.type_text(cx, "My Radio");
    stand.press(cx, "enter");
    assert!(stand.shows(cx, "Say where the song goes: put {query} in the address."));
    for (address, problem) in [
        (
            "example.com/{query}",
            "The address must start with https://",
        ),
        ("https://example.com/{song}", "{song} is not known."),
        ("https://{query}.com/", "The site must be fixed"),
    ] {
        stand.fill(cx, "provider-address", address);
        assert!(stand.shows(cx, problem), "{address}");
        stand.press(cx, "enter");
        assert_eq!(stand.ids().len(), 11);
    }
    stand.fill(cx, "provider-address", RADIO);
    assert!(stand.shows(cx, "https://example.com/find?q=AC%2FDC%20Thunderstruck"));
    stand.fill(cx, "provider-name", "spotify");
    stand.click(cx, "provider-save");
    assert!(stand.shows(cx, "There already is a provider named \"Spotify\"."));
    stand.fill(cx, "provider-name", "My Radio");
    stand.click(cx, "provider-save");
    assert_eq!(stand.ids().last().unwrap(), "own-my-radio");
    assert!(
        stand.is_focused(cx, "own-my-radio"),
        "the new one has the keyboard"
    );
    assert!(!stand.has(cx, "provider-form"));

    // Enter opens the form of the row, and cancelling changes nothing.
    stand.press(cx, "enter");
    assert!(stand.shows(cx, "Edit My Radio"));
    stand.type_text(cx, "Other");
    let before = stand.songs();
    stand.click(cx, "provider-cancel");
    assert_eq!(stand.songs(), before);
    assert!(stand.is_focused(cx, "own-my-radio"));
    stand.press(cx, "enter");
    stand.type_text(cx, "Other Radio");
    stand.press(cx, "enter");
    let songs = stand.songs();
    assert_eq!(songs.providers.len(), 1);
    assert_eq!(songs.providers[0].name, "Other Radio");
    assert_eq!(
        songs.providers[0].icon, None,
        "only what was changed is written"
    );
}

#[gpui_kit::test]
fn an_icon_is_chosen_or_typed(cx: &mut TestAppContext) {
    let stand = Stand::new(cx);
    stand.add(cx, "Radio", RADIO);
    let icon = |stand: &Stand| stand.songs().providers[0].icon.clone();
    let choose = |cx: &mut TestAppContext, text: &str| {
        stand.press(cx, "enter");
        stand.click(cx, "provider-icon");
        stand.type_text(cx, text);
        stand.press(cx, "enter");
    };
    choose(cx, "headph");
    stand.click(cx, "provider-save");
    assert_eq!(icon(&stand).as_deref(), Some("headphones"));
    choose(cx, "\u{1f3b7}");
    stand.click(cx, "provider-save");
    assert_eq!(icon(&stand).as_deref(), Some("\u{1f3b7}"));
    choose(cx, "qqqq");
    assert!(stand.shows(cx, "There is no icon named \u{201c}qqqq\u{201d}."));
    stand.click(cx, "provider-save");
    assert_eq!(icon(&stand).as_deref(), Some("\u{1f3b7}"));
}

#[gpui_kit::test]
fn the_example_opens_in_the_browser(cx: &mut TestAppContext) {
    let stand = Stand::new(cx);
    stand.click(cx, "add-provider");
    // Nothing to try yet.
    stand.click(cx, "provider-try");
    stand.fill(
        cx,
        "provider-address",
        "https://example.com/{artist}/{title}",
    );
    assert!(stand.app.opened.list().is_empty());
    stand.click(cx, "provider-try");
    settle(cx, "opening the example", |_| {
        let opened = stand.app.opened.list();
        opened
            .iter()
            .any(|it| it.contains("https://example.com/AC%20DC/Thunderstruck"))
    });
    assert_eq!(stand.songs(), SongSettings::default(), "nothing was saved");
}

#[gpui_kit::test]
fn the_keyboard_does_everything(cx: &mut TestAppContext) {
    let stand = Stand::new(cx);
    stand.click(cx, row("spotify"));
    stand.press(cx, "up");
    assert!(stand.is_focused(cx, "spotify"), "it is the first");
    stand.press(cx, "down");
    assert!(stand.is_focused(cx, "soundcloud"));
    stand.press(cx, "space");
    assert!(!stand.is_on("soundcloud"));
    stand.press(cx, "space");
    assert!(stand.is_on("soundcloud"));
    stand.press(cx, "alt-up");
    assert_eq!(stand.ids()[..2], ["soundcloud", "spotify"]);
    stand.press(cx, "alt-up");
    stand.press(cx, "alt-down");
    assert_eq!(stand.ids(), BUILT_IN);
    assert!(
        stand.is_focused(cx, "soundcloud"),
        "the keyboard moves along"
    );

    // A built-in one cannot be removed, its copy can.
    stand.press(cx, "delete");
    assert_eq!(stand.ids(), BUILT_IN);
    stand.press(cx, mod_key!("d"));
    assert_eq!(stand.ids()[2], "own-soundcloud-copy");
    assert!(stand.is_focused(cx, "own-soundcloud-copy"));
    stand.press(cx, "delete");
    assert_eq!(stand.ids(), BUILT_IN);
    assert!(stand.is_focused(cx, "youtube-music"), "the next one");
    assert!(stand.shows(cx, "Removed \u{201c}SoundCloud copy\u{201d}."));
    stand.press(cx, mod_key!("z"));
    assert_eq!(stand.ids()[2], "own-soundcloud-copy");
    assert!(stand.is_focused(cx, "own-soundcloud-copy"));
    assert!(!stand.has(cx, "undo-providers"));
}

#[gpui_kit::test]
fn the_menus_offer_what_fits(cx: &mut TestAppContext) {
    let stand = Stand::new(cx);
    let menus = Menus(stand.window);
    let first = ["Edit", "Duplicate", "Turn Off", "Move Down"];
    menus.check(cx, entry("spotify"), &first);
    menus.check_keys(cx, &first);
    let last = ["Make Default", "Edit", "Duplicate", "Turn On", "Move Up"];
    menus.check(cx, entry("genius"), &last);
    // The button has the same ones.
    stand.click(cx, "more-genius");
    assert_eq!(menus.items(cx), last);
    menus.choose(cx, "Make Default");
    assert_eq!(stand.songs().opens_in().unwrap().id, "genius");
    assert!(stand.is_on("genius"));
    assert!(stand.shows(cx, "Genius (lyrics), default"));

    menus.take(cx, entry("youtube"), "Duplicate");
    menus.check(
        cx,
        entry("own-youtube-copy"),
        &[
            "Make Default",
            "Edit",
            "Duplicate",
            "Turn Off",
            "Move Up",
            "Move Down",
            "Remove",
        ],
    );
    menus.take(cx, entry("own-youtube-copy"), "Remove");
    assert_eq!(stand.ids(), BUILT_IN);
    menus.take(cx, entry("youtube"), "Move Down");
    menus.take(cx, entry("youtube"), "Turn Off");
    assert_eq!(stand.ids()[4], "youtube");
    assert!(!stand.is_on("youtube"));
    menus.take(cx, entry("youtube"), "Edit");
    menus.check_field(cx, "provider-address");
}

#[gpui_kit::test]
fn a_changed_one_and_all_built_in_ones_are_reset(cx: &mut TestAppContext) {
    let stand = Stand::new(cx);
    let menus = Menus(stand.window);
    assert!(!stand.has(cx, "reset-providers"), "nothing to reset");
    menus.take(cx, entry("deezer"), "Edit");
    stand.type_text(cx, "Dee");
    stand.press(cx, "enter");
    assert!(stand.shows(cx, "Dee, www.deezer.com/search/{query}"));
    let changed = stand.songs();
    menus.take(cx, entry("deezer"), "Reset to Original");
    assert_eq!(stand.songs(), SongSettings::default());
    stand.click(cx, "undo-providers");
    assert_eq!(stand.songs(), changed);

    stand.add(cx, "Radio", RADIO);
    stand.press(cx, "alt-up");
    stand.click(cx, "switch-spotify");
    assert!(!stand.is_on("spotify"));
    let changed = stand.songs();
    stand.click(cx, "reset-providers");
    let mut expected = BUILT_IN.to_vec();
    expected.push("own-radio");
    assert_eq!(stand.ids(), expected);
    assert!(stand.is_on("spotify"));
    assert!(!stand.has(cx, "reset-providers"));
    stand.click(cx, "undo-providers");
    assert_eq!(stand.songs(), changed);
    // The setting around the list has it, too.
    let at = stand.act(cx, |window, _| {
        let setting = window.find("setting-songs.providers").bounds();
        setting.origin + gpui_kit::point(px(24.0), px(16.0))
    });
    menus.right_click_at(cx, at);
    assert_eq!(menus.items(cx), ["Reset Built-in Providers"]);
    menus.choose(cx, "Reset Built-in Providers");
    assert_eq!(stand.ids(), expected);
}

#[gpui_kit::test]
fn a_provider_is_dragged_to_its_place(cx: &mut TestAppContext) {
    let stand = Stand::new(cx);
    let center = |cx: &mut TestAppContext, id: &str| {
        stand.act(cx, |window, _| {
            let bounds = window.find(row(id)).bounds();
            gpui_kit::point(bounds.left() + px(200.0), bounds.center().y)
        })
    };
    let drag = |cx: &mut TestAppContext, from: &str, to: &str| {
        let (from, to) = (center(cx, from), center(cx, to));
        let middle = gpui_kit::point(from.x, (from.y + to.y) / 2.0);
        stand.act(cx, |window, cx| {
            window.pointer_move(from, None, cx);
            window.pointer_down(from, MouseButton::Left, cx);
            for at in [middle, to] {
                window.pointer_move(at, Some(MouseButton::Left), cx);
                window.render_frame(cx);
            }
            window.pointer_up(to, MouseButton::Left, cx);
        });
    };
    drag(cx, "deezer", "spotify");
    assert_eq!(stand.ids()[..3], ["deezer", "spotify", "soundcloud"]);
    drag(cx, "deezer", "soundcloud");
    assert_eq!(stand.ids()[..3], ["spotify", "soundcloud", "deezer"]);
    assert!(stand.is_focused(cx, "deezer"));
}

#[gpui_kit::test]
fn the_default_provider_follows_the_list(cx: &mut TestAppContext) {
    let stand = Stand::new(cx);
    assert!(stand.shows(cx, "The music provider that a recognized song opens in."));
    assert!(stand.shows(cx, "Spotify, default"));
    stand.click(cx, "switch-spotify");
    assert!(stand.shows(cx, "Spotify is off, so songs open in SoundCloud."));
    assert!(stand.shows(cx, "SoundCloud, default"));
    let set = |id: &str| {
        let settings = &stand.app.services.settings;
        settings.set_value("songs.default_provider", id)
    };
    assert!(set("spotify").is_err() && set("tidal").is_err());
    stand.click(cx, "switch-tidal");
    set("tidal").unwrap();
    assert!(stand.shows(cx, "TIDAL, default"));
    // With few of them the choices stand side by side, and with none it says what to do.
    for id in ["soundcloud", "youtube-music", "youtube", "apple-music"] {
        stand.click(cx, SharedString::from(format!("switch-{id}")));
    }
    stand.act(cx, |_, _| {});
    stand.act(cx, |window, cx| {
        window.within("songs.default_provider").click(0_usize, cx);
    });
    assert_eq!(stand.songs().default_provider, "deezer");
    for id in ["deezer", "tidal"] {
        stand.click(cx, SharedString::from(format!("switch-{id}")));
    }
    assert!(stand.shows(cx, "All music providers are off."));
}

#[gpui_kit::test]
fn a_broken_entry_written_by_hand_says_what_is_wrong(cx: &mut TestAppContext) {
    let stand = Stand::with(cx, 1200.0, |songs| {
        songs.providers = vec![MusicProvider::new("mine", "Mine", "https://example.com/")];
    });
    assert!(stand.shows(cx, "Mine, example.com/. Say where the song goes"));
    let menus = Menus(stand.window);
    menus.right_click(cx, entry("mine"));
    assert!(!menus.items(cx).contains(&"Make Default".to_owned()));
    menus.choose(cx, "Edit");
    stand.fill(cx, "provider-address", RADIO);
    stand.press(cx, "enter");
    assert!(stand.songs().offered().iter().any(|it| it.id == "mine"));
}

#[gpui_kit::test]
fn the_page_scrolls_along_with_the_keyboard(cx: &mut TestAppContext) {
    let stand = Stand::with(cx, 560.0, |_| {});
    let is_in_view = |cx: &mut TestAppContext, id: &str| {
        stand.act(cx, |_, _| {});
        stand.act(cx, |window, _| {
            let bounds = window.find(row(id)).bounds();
            bounds.top() >= px(0.0) && bounds.bottom() <= window.viewport_size().height
        })
    };
    assert!(!is_in_view(cx, "genius"));
    stand.click(cx, row("spotify"));
    for _ in 1..11 {
        stand.press(cx, "down");
    }
    assert!(stand.is_focused(cx, "genius"));
    assert!(is_in_view(cx, "genius"));
}

#[gpui_kit::test]
fn the_palette_finds_the_settings(cx: &mut TestAppContext) {
    let stand = Stand::new(cx);
    let engine = stand.app.services.finder.engine();
    let found = |text: &str| -> Vec<String> {
        let items = engine.query(text).items.into_iter().map(|item| item.id);
        items
            .filter(|id| id.starts_with("setting:songs."))
            .collect()
    };
    assert_eq!(found("music providers")[0], "setting:songs.providers");
    assert_eq!(found("open songs in"), ["setting:songs.default_provider"]);
    assert_eq!(found("songs to keep"), ["setting:songs.history_limit"]);
    assert_eq!(found("recognition service"), ["setting:songs.accepted"]);
}
