//! The Extensions page over a real extension host, in a window that is not shown.
//!
//! Extensions draw on threads of their own, whose messages Native Shell gives to the first GPUI
//! application of a process. So whatever waits for a page to run is in one test,
//! [`pages_of_extensions_run_inside_the_page`]; the others look only at the application's part.

use deck_core::serde_json::{Value, json};
use deck_ext::{ExtensionHost, ExtensionState};
use gpui_kit::base::Root;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Entity, Focusable as _, TestAppContext, Window, px, size,
};
use rizzy_deck::pages::extensions::ExtensionsPage;
use rizzy_deck::palette::PaletteView;
use rizzy_deck::services::headless::{Headless, settle};
use rizzy_deck::services::{Backends, Request};
use std::path::{Path, PathBuf};
use tempfile::TempDir;

struct Fixture {
    app: Headless,
    page: Entity<ExtensionsPage>,
    window: AnyWindowHandle,
    folder: TempDir,
}

impl Fixture {
    fn open(cx: &mut TestAppContext) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        Self::with(app, folder, cx)
    }

    fn with(app: Headless, folder: TempDir, cx: &mut TestAppContext) -> Self {
        app.install(cx);
        let (page, window) = app.open_page::<ExtensionsPage>(cx);
        // The focus of a window that is not active tells nobody that it moved.
        act(cx, window, |window, _| window.activate_window());
        Self {
            app,
            page,
            window,
            folder,
        }
    }

    fn host(&self) -> ExtensionHost {
        self.app.services.extensions.host().unwrap()
    }

    fn state(&self, id: &str) -> Option<ExtensionState> {
        self.host().extension(id).map(|info| info.state)
    }

    fn click(&self, cx: &mut TestAppContext, id: &'static str) {
        act(cx, self.window, |window, cx| window.click(id, cx));
    }

    fn press(&self, cx: &mut TestAppContext, key: &str) {
        act(cx, self.window, |window, cx| window.press(key, cx));
    }

    /// Whether the page has an element with this id now.
    fn has(&self, cx: &mut TestAppContext, id: &'static str) -> bool {
        look(cx, self.window, |window, _| window.try_find(id).is_some())
    }

    /// The word for the state in the row of an extension.
    fn word(&self, cx: &mut TestAppContext, row: &'static str) -> Option<String> {
        look(cx, self.window, |window, _| {
            window.try_find(row)?;
            let state = window.within(row).try_find("state")?;
            state.label().map(|label| label.to_string())
        })
    }

    /// A folder with an extension to install.
    fn extension(&self, id: &str, extra: Value) -> PathBuf {
        let folder = self.folder.path().join("sources").join(id);
        write_extension(&folder, id, extra);
        folder
    }

    fn inspect(&self, folder: PathBuf, cx: &mut TestAppContext) {
        act(cx, self.window, |window, cx| {
            self.page
                .update(cx, |page, cx| page.inspect_folder(folder, window, cx));
        });
    }

    fn problem(&self, cx: &mut TestAppContext) -> Option<String> {
        self.page
            .read_with(cx, |page, _| page.problem())
            .map(|text| text.to_string())
    }
}

fn act(cx: &mut TestAppContext, window: AnyWindowHandle, f: impl FnOnce(&mut Window, &mut App)) {
    look(cx, window, f);
    cx.run_until_parked();
}

fn look<T>(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    f: impl FnOnce(&mut Window, &mut App) -> T,
) -> T {
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let result = f(window, cx);
        window.render_frame(cx);
        result
    })
    .unwrap()
}

fn write_extension(folder: &Path, id: &str, extra: Value) {
    let mut manifest = json!({
        "manifest_version": 1, "id": id, "name": id, "version": "1.0.0", "entry": "App.tsx",
        "pages": [{ "id": "main", "title": "Main" }]
    });
    if let (Value::Object(manifest), Value::Object(extra)) = (&mut manifest, extra) {
        manifest.extend(extra);
    }
    std::fs::create_dir_all(folder).unwrap();
    std::fs::write(folder.join("manifest.json"), manifest.to_string()).unwrap();
    let code = r#"import { mount, Text } from "nsh"; mount(() => <Text>Hello</Text>);"#;
    std::fs::write(folder.join("App.tsx"), code).unwrap();
}

#[gpui_kit::test]
fn an_extension_is_turned_off_and_on(cx: &mut TestAppContext) {
    let f = Fixture::open(cx);
    assert_eq!(f.word(cx, "extension-color-tools").as_deref(), Some("On"));
    f.click(cx, "enabled");
    settle(cx, "turning it off", |cx| {
        f.word(cx, "extension-color-tools").as_deref() == Some("Off")
    });
    assert_eq!(f.state("color-tools"), Some(ExtensionState::Disabled));
    let command = "ext.color-tools.open";
    assert!(f.app.services.commands.get(command).is_none());
    // Its settings are not there while it is off.
    assert!(!f.has(cx, "setting-ext.color-tools.uppercase"));

    f.click(cx, "enabled");
    settle(cx, "turning it on", |cx| {
        f.word(cx, "extension-color-tools").as_deref() == Some("On")
    });
    assert!(f.app.services.commands.get(command).is_some());
    assert!(f.has(cx, "setting-ext.color-tools.uppercase"));
}

#[gpui_kit::test]
fn settings_go_to_the_host_and_follow_it(cx: &mut TestAppContext) {
    let f = Fixture::open(cx);
    let uppercase = |f: &Fixture| f.host().settings("color-tools").unwrap()["uppercase"].clone();
    f.click(cx, "ext.color-tools.uppercase");
    assert_eq!(uppercase(&f), json!(true));
    // It is not the default any more, so it can be reset.
    f.click(cx, "reset-ext.color-tools.uppercase");
    assert_eq!(uppercase(&f), json!(false));
    // The extension, or a second view of it, changes it.
    let checked = |cx: &mut TestAppContext| {
        look(cx, f.window, |window, _| {
            window.find("ext.color-tools.uppercase").checked()
        })
    };
    assert_eq!(checked(cx), Some(false));
    f.host()
        .set_setting("color-tools", "uppercase", Some(json!(true)))
        .unwrap();
    settle(cx, "the switch", |cx| checked(cx) == Some(true));
    // Written where the next start reads it.
    let stored = f
        .app
        .services
        .paths
        .data_dir
        .join("extension-data/color-tools/settings.json");
    assert!(std::fs::read_to_string(stored).unwrap().contains("true"));
}

#[gpui_kit::test]
fn nothing_is_installed_before_it_is_reviewed(cx: &mut TestAppContext) {
    let f = Fixture::open(cx);
    let extra = json!({ "name": "Demo", "capabilities": { "clipboard": true } });
    let folder = f.extension("demo", extra);

    // The button asks for a folder.
    f.click(cx, "install");
    assert!(cx.did_prompt_for_paths());
    let chosen = folder.clone();
    cx.simulate_path_prompt_response(move |options| {
        assert!(options.directories && !options.files);
        Some(vec![chosen])
    });
    settle(cx, "the review", |cx| f.has(cx, "accept"));
    assert_eq!(f.state("demo"), None);
    f.press(cx, "escape");
    assert!(!f.has(cx, "accept"));
    assert_eq!(f.state("demo"), None);

    // A command leads to the same place.
    f.app.services.request(Request::Remote(
        rizzy_deck::cli::RemoteCommand::Invoke {
            id: "extensions.install".into(),
            args: json!({ "folder": folder }),
        },
        deck_core::flume::unbounded().0,
    ));
    settle(cx, "the review", |cx| f.has(cx, "accept"));
    f.click(cx, "install-only");
    settle(cx, "the installation", |cx| {
        f.word(cx, "extension-demo").as_deref() == Some("Off")
    });

    // Turning it on shows again what it may do.
    f.click(cx, "enabled");
    assert_eq!(f.state("demo"), Some(ExtensionState::Disabled));
    f.click(cx, "accept");
    settle(cx, "enabling", |cx| {
        f.word(cx, "extension-demo").as_deref() == Some("On")
    });

    // An update that asks for more is off until that is allowed.
    let more =
        json!({ "version": "2.0.0", "capabilities": { "clipboard": true, "palette": true } });
    f.extension("demo", more);
    f.host().install(&folder, true).unwrap();
    settle(cx, "the update", |cx| f.has(cx, "needs-approval"));
    f.click(cx, "review");
    f.click(cx, "accept");
    settle(cx, "the approval", |_| {
        f.state("demo") == Some(ExtensionState::Enabled)
    });
}

#[gpui_kit::test]
fn what_changed_after_the_review_is_not_enabled(cx: &mut TestAppContext) {
    let f = Fixture::open(cx);
    let folder = f.extension("sly", json!({}));
    f.inspect(folder, cx);
    settle(cx, "the review", |cx| f.has(cx, "accept"));
    f.extension("sly", json!({ "capabilities": { "clipboard": true } }));
    f.click(cx, "accept");
    settle(cx, "the refusal", |cx| {
        f.problem(cx)
            .is_some_and(|text| text.contains("changed in the meantime"))
    });
    assert_eq!(f.state("sly"), None);
    assert!(f.has(cx, "problem"), "the page says so");
}

#[gpui_kit::test]
fn a_folder_without_an_extension_is_refused_with_the_reason(cx: &mut TestAppContext) {
    let f = Fixture::open(cx);
    f.inspect(f.folder.path().to_owned(), cx);
    settle(cx, "the refusal", |cx| {
        f.problem(cx)
            .is_some_and(|text| text.contains("no manifest.json"))
    });
    let built_in = f.extension("color-tools", json!({}));
    f.inspect(built_in, cx);
    settle(cx, "the refusal", |cx| {
        f.problem(cx)
            .is_some_and(|text| text.contains("another id"))
    });
    let wrong = f.extension("wrong", json!({ "capabilities": { "network": ["*"] } }));
    f.inspect(wrong, cx);
    settle(cx, "the refusal", |cx| {
        f.problem(cx)
            .is_some_and(|text| text.contains("capabilities.network"))
    });
}

#[gpui_kit::test]
fn a_broken_extension_says_why_and_can_be_mended(cx: &mut TestAppContext) {
    let f = Fixture::open(cx);
    let dir = f.host().directory().join("torn");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("manifest.json"), "{").unwrap();
    f.app
        .services
        .request(Request::Invoke(deck_core::command::Invocation::new(
            "extensions.reload",
        )));
    settle(cx, "the row", |cx| {
        f.word(cx, "extension-torn").as_deref() == Some("Broken")
    });
    f.click(cx, "extension-torn");
    assert!(f.has(cx, "broken"));
    f.click(cx, "enabled");
    assert!(!f.has(cx, "accept"), "there is nothing to enable");
    write_extension(&dir, "torn", json!({}));
    f.click(cx, "reload");
    settle(cx, "the mended one", |cx| {
        f.word(cx, "extension-torn").as_deref() == Some("Off")
    });
}

#[gpui_kit::test]
fn uninstalling_keeps_or_deletes_the_data(cx: &mut TestAppContext) {
    let f = Fixture::open(cx);
    let setting = json!([{ "key": "loud", "title": "Loud", "type": "toggle" }]);
    let folder = f.extension("demo", json!({ "settings": setting }));
    let data = f.app.services.paths.data_dir.join("extension-data/demo");
    for delete in [false, true] {
        f.host().install(&folder, false).unwrap();
        f.host().enable("demo").unwrap();
        f.host()
            .set_setting("demo", "loud", Some(json!(true)))
            .unwrap();
        settle(cx, "the row", |cx| f.has(cx, "extension-demo"));
        f.click(cx, "extension-demo");
        f.click(cx, "uninstall");
        if delete {
            f.click(cx, "delete-data");
        }
        assert!(look(cx, f.window, |window, cx| window.has_active_dialog(cx)));
        f.press(cx, "escape");
        assert!(f.state("demo").is_some(), "Escape changes nothing");
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        f.click(cx, "uninstall");
        if delete {
            f.click(cx, "delete-data");
        }
        f.click(cx, "ok");
        settle(cx, "the removal", |cx| !f.has(cx, "extension-demo"));
        assert_eq!(f.state("demo"), None);
        assert_eq!(data.join("settings.json").exists(), !delete);
        assert_eq!(f.problem(cx), None);
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
    }
}

#[gpui_kit::test]
fn the_list_works_from_the_keyboard(cx: &mut TestAppContext) {
    let f = Fixture::open(cx);
    let selected = |cx: &mut TestAppContext, id: &'static str| {
        look(cx, f.window, |window, _| {
            let row = window.find(id);
            row.focused() == Some(true) && row.selected() == Some(true)
        })
    };
    assert!(selected(cx, "extension-color-tools"));
    f.press(cx, "down");
    assert!(selected(cx, "developer"));
    settle(cx, "the files for authors", |_| {
        let sdk = f.app.services.paths.data_dir.join("extension-sdk");
        sdk.join("deck-ui.d.ts").is_file() && sdk.join("color-tools-tsx/App.tsx").is_file()
    });
    f.press(cx, "down");
    assert!(selected(cx, "extension-color-tools"), "it goes around");
    f.press(cx, "end");
    settle(cx, "the example", |cx| {
        look(cx, f.window, |window, _| {
            window.find("install-example").disabled() != Some(true)
        })
    });
    f.click(cx, "install-example");
    settle(cx, "the review", |cx| f.has(cx, "accept"));
}

#[gpui_kit::test]
fn a_narrow_page_shows_the_list_and_the_detail_in_turn(cx: &mut TestAppContext) {
    let f = Fixture::open(cx);
    cx.simulate_window_resize(f.window, size(px(410.0), px(600.0)));
    assert!(f.has(cx, "extension-color-tools"));
    assert!(!f.has(cx, "enabled"));
    f.press(cx, "enter");
    assert!(f.has(cx, "enabled"));
    assert!(!f.has(cx, "extension-color-tools"));
    let (toggle, frame) = look(cx, f.window, |window, _| {
        (window.find("enabled").bounds(), window.viewport_size())
    });
    assert!(toggle.right() <= frame.width, "{toggle:?}");
    f.press(cx, "escape");
    assert!(f.has(cx, "extension-color-tools"));
}

#[gpui_kit::test]
fn a_service_that_failed_says_what_to_do(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    // A file is in the way of the folder.
    std::fs::write(app.services.paths.data_dir.join("extensions"), "").unwrap();
    let backends = app.backends();
    app.run(backends).unwrap();
    let problems = app
        .services
        .diagnostics
        .of(rizzy_deck::services::ServiceId::Extensions);
    assert!(
        problems[0]
            .fix
            .as_ref()
            .unwrap()
            .contains("start rizzy-deck again")
    );
    let f = Fixture::with(app, folder, cx);
    assert!(!f.has(cx, "install"));
    assert!(!f.has(cx, "developer"));
}

#[gpui_kit::test]
fn the_page_waits_for_the_service(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::prepare(folder.path()).unwrap();
    let mut f = Fixture::with(app, folder, cx);
    assert!(!f.has(cx, "extension-color-tools"));
    let backends = Backends {
        extensions: Some(vec![deck_ext::color_tools::BUILT_IN]),
        ..Backends::none()
    };
    f.app.run(backends).unwrap();
    settle(cx, "the list", |cx| f.has(cx, "extension-color-tools"));
    // And shows the first one, as if it had been there from the start.
    assert!(f.has(cx, "enabled"));
}

fn palette(cx: &mut TestAppContext) -> Option<(Entity<PaletteView>, AnyWindowHandle)> {
    cx.windows().into_iter().find_map(|window| {
        let root = window.downcast::<Root>()?;
        let view = root.read_with(cx, |root, _| root.view().clone()).ok()?;
        Some((view.downcast::<PaletteView>().ok()?, window))
    })
}

/// Chooses the first row of the palette that this text finds.
fn choose(f: &Fixture, cx: &mut TestAppContext, query: &str, title: &str) {
    f.app.services.request(Request::ShowPalette);
    settle(cx, "the palette", |cx| palette(cx).is_some());
    let (view, window) = palette(cx).unwrap();
    act(cx, window, |window, cx| {
        view.update(cx, |view, cx| view.set_query(query, window, cx));
    });
    settle(cx, title, |cx| {
        view.read_with(cx, |view, _| {
            view.selected_row().is_some_and(|row| row.title == title)
        })
    });
    act(cx, window, |window, cx| window.press("enter", cx));
}

#[gpui_kit::test]
fn pages_of_extensions_run_inside_the_page(cx: &mut TestAppContext) {
    let f = Fixture::open(cx);
    let running = |cx: &mut TestAppContext| {
        look(cx, f.window, |_, cx| {
            let surface = f.page.read(cx).surface();
            surface.is_some_and(|surface| surface.read(cx).is_running())
        })
    };
    let title = |cx: &mut TestAppContext| {
        look(cx, f.window, |_, cx| {
            let surface = f.page.read(cx).surface()?;
            Some(surface.read(cx).title().to_string())
        })
    };

    // From the page.
    f.click(cx, "open-main");
    settle(cx, "Color Tools", running);
    let focused = look(cx, f.window, |window, cx| {
        let surface = f.page.read(cx).surface().unwrap().clone();
        surface.focus_handle(cx).contains_focused(window, cx)
    });
    assert!(focused, "the extension has the keyboard");
    f.press(cx, "alt-left");
    assert!(f.page.read_with(cx, |page, _| page.surface().is_none()));

    // From the palette, by its command.
    choose(&f, cx, "open color tools", "Open Color Tools");
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    settle(cx, "Color Tools", running);
    // A reload starts it anew.
    f.click(cx, "reload-page");
    settle(cx, "the reload", running);
    f.click(cx, "back");

    // An answer to what is typed in the palette.
    choose(&f, cx, "#ff8800", "#ff8800");
    settle(cx, "copying", |cx| {
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        copied.as_deref() == Some("#ff8800") || f.app.copied.list() == ["#ff8800"]
    });

    // A page that no command of its extension opens has a row of its own.
    let quiet = f.extension(
        "quiet",
        json!({ "name": "Quiet", "pages": [
        { "id": "main", "title": "Silent Page" }] }),
    );
    f.host().install(&quiet, false).unwrap();
    f.host().enable("quiet").unwrap();
    choose(&f, cx, "silent page", "Silent Page");
    settle(cx, "the page of the other extension", |cx| {
        title(cx).as_deref() == Some("Silent Page") && running(cx)
    });

    // Its extension goes while it is open.
    f.host().disable("quiet").unwrap();
    settle(cx, "the error", |cx| {
        look(cx, f.window, |_, cx| {
            let surface = f.page.read(cx).surface().unwrap();
            surface.read(cx).error().is_some()
        })
    });
    f.click(cx, "back");

    // A panel opens in the palette, from the page and from the palette.
    f.click(cx, "extension-color-tools");
    f.click(cx, "item-convert");
    settle(cx, "the panel", shows_panel);
    f.app.services.request(Request::HidePalette);
    settle(cx, "closing the palette", |cx| palette(cx).is_none());
    choose(&f, cx, "convert a color", "Convert a Color");
    settle(cx, "the panel", shows_panel);
}

/// Whether the palette has something in place of its search.
fn shows_panel(cx: &mut TestAppContext) -> bool {
    palette(cx).is_some_and(|(_, window)| {
        look(cx, window, |window, _| {
            window.try_find("palette-search").is_none()
        })
    })
}

#[gpui_kit::test]
fn without_extensions_the_page_helps_to_write_one(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let mut app = Headless::prepare(folder.path()).unwrap();
    let mut backends = app.backends();
    backends.extensions = Some(Vec::new());
    app.run(backends).unwrap();
    let f = Fixture::with(app, folder, cx);
    settle(cx, "the example", |cx| {
        look(cx, f.window, |window, _| {
            window.find("install-example").disabled() != Some(true)
        })
    });
}
