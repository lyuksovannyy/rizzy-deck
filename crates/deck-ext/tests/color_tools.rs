//! Color Tools as people use it, in Rust and in TSX: on a real engine without a window, connected
//! to a real host.

use std::time::Duration;

use deck_core::command::CommandRegistry;
use deck_core::paths::Paths;
use deck_ext::{Connection, ExtensionHost, HostTheme, Target, color_tools};
use nsh_testing::Headless;
use serde_json::json;

const WAIT: Duration = Duration::from_secs(20);

struct Fixture {
    #[cfg_attr(not(feature = "tsx"), allow(dead_code))]
    root: tempfile::TempDir,
    #[cfg_attr(not(feature = "tsx"), allow(dead_code))]
    registry: CommandRegistry,
    host: ExtensionHost,
}

fn fixture() -> Fixture {
    let root = tempfile::tempdir().unwrap();
    let registry = CommandRegistry::new();
    let paths = Paths::with_root(root.path());
    let host = ExtensionHost::new(&paths, registry.clone(), &[color_tools::BUILT_IN]).unwrap();
    Fixture {
        root,
        registry,
        host,
    }
}

/// Opens a page or panel headless. The connection to the host must be kept.
fn open(host: &ExtensionHost, target: &Target) -> (Headless, Connection) {
    let (config, connection) = host.engine_config(target).unwrap();
    (Headless::start(config).unwrap(), connection)
}

fn page_converts_saves_and_sets(f: &Fixture, id: &str) {
    let target = Target {
        params: json!({"color": "#ff0"}),
        ..Target::page(id, "main")
    };
    let (mut app, _connection) = open(&f.host, &target);
    app.wait_for("rgb(255, 255, 0)").unwrap();
    app.type_text("Color", "000").unwrap();
    app.wait_for("hsl(0, 100%, 50%)").unwrap();
    app.wait_for("Save a color to keep it here.").unwrap();

    app.press("Save").unwrap();
    app.wait_for_gone("Save a color to keep it here.", WAIT)
        .unwrap();

    app.press("Uppercase hex").unwrap();
    app.wait_for("#FF0000").unwrap();
    assert_eq!(f.host.settings(id).unwrap()["uppercase"], true);

    app.press("#FF0000").unwrap();
    app.wait_for("Copied").unwrap();
    assert_eq!(app.screen().clipboard(), Some("#FF0000"));
    drop(app);

    // Another instance finds what was saved.
    let (mut app, _connection) = open(&f.host, &Target::page(id, "main"));
    app.wait_for("rgb(34, 197, 94)").unwrap();
    app.wait_for_gone("Save a color to keep it here.", WAIT)
        .unwrap();
}

#[test]
fn the_rust_page_converts_saves_and_sets() {
    page_converts_saves_and_sets(&fixture(), "color-tools");
}

#[test]
fn the_panel_shows_only_the_conversion() {
    let f = fixture();
    let (mut app, _connection) = open(&f.host, &Target::panel("color-tools", "convert"));
    app.wait_for("rgb(34, 197, 94)").unwrap();
    assert!(!app.screen().shows("Contrast"));
}

#[test]
fn a_theme_change_does_not_disturb_a_page() {
    let f = fixture();
    let (mut app, _connection) = open(&f.host, &Target::page("color-tools", "main"));
    app.wait_for("rgb(34, 197, 94)").unwrap();
    f.host.set_theme(HostTheme {
        dark: true,
        ..HostTheme::default()
    });
    app.wait(Duration::from_millis(50)).unwrap();
    assert!(app.screen().shows("rgb(34, 197, 94)"));
}

#[cfg(feature = "tsx")]
mod tsx {
    use std::path::Path;

    use super::*;
    use deck_core::command::Invocation;
    use deck_ext::{ExtensionState, HostEvent};
    use serde_json::Value;

    const ID: &str = "color-tools-tsx";

    fn install(f: &Fixture) {
        let source =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../extensions/examples/color-tools-tsx");
        let manifest = f.host.install(&source, false).unwrap();
        assert_eq!(manifest.id, ID);
        assert_eq!(
            f.host.extension(ID).unwrap().state,
            ExtensionState::Disabled,
            "it runs only once it is enabled"
        );
        f.host.enable(ID).unwrap();
        assert!(f.root.path().join("data/extensions").join(ID).is_dir());
    }

    #[test]
    fn the_tsx_page_converts_saves_and_sets() {
        let f = fixture();
        install(&f);
        page_converts_saves_and_sets(&f, ID);
    }

    #[test]
    fn uninstalling_with_its_data_forgets_what_a_running_page_saved() {
        let f = fixture();
        install(&f);
        let (mut app, _connection) = open(&f.host, &Target::page(ID, "main"));
        app.wait_for("Save a color to keep it here.").unwrap();
        app.press("Save").unwrap();
        app.wait_for_gone("Save a color to keep it here.", WAIT)
            .unwrap();
        // The page still runs, as one on the screen does at that moment.
        f.host.uninstall(ID, true).unwrap();
        drop(app);
        install(&f);
        let (mut app, _connection) = open(&f.host, &Target::page(ID, "main"));
        app.wait_for("rgb(34, 197, 94)").unwrap();
        app.wait(Duration::from_millis(100)).unwrap();
        assert!(app.screen().shows("Save a color to keep it here."));
    }

    #[test]
    fn the_tsx_background_answers_the_palette_and_commands() {
        let f = fixture();
        install(&f);
        let results = f.host.query_palette("rgb(255 0 0)");
        // Both extensions are asked.
        let mut titles = Vec::new();
        for _ in 0..2 {
            let rows = results.recv_timeout(WAIT).expect("an answer");
            titles.extend(rows.into_iter().map(|r| (r.extension, r.row.title)));
        }
        assert!(
            titles.contains(&(ID.to_owned(), "#ff0000".to_owned())),
            "{titles:?}"
        );

        let events = f.host.events();
        f.registry
            .invoke(&Invocation::new("ext.color-tools-tsx.random"))
            .unwrap();
        let event = events.recv_timeout(WAIT).unwrap();
        assert!(
            matches!(&event, HostEvent::Notify { extension, .. } if extension == ID),
            "{event:?}"
        );
    }

    /// Installs and enables an extension of one file, invokes its command and returns the first
    /// thing the app hears of it.
    fn run(f: &Fixture, capabilities: Value, code: &str) -> HostEvent {
        let source = tempfile::tempdir().unwrap();
        let manifest = json!({
            "manifest_version": 1, "id": "probe", "name": "Probe", "version": "1.0.0",
            "entry": "App.tsx", "capabilities": capabilities,
            "commands": [{ "id": "go", "title": "Go" }]
        });
        std::fs::write(source.path().join("manifest.json"), manifest.to_string()).unwrap();
        std::fs::write(source.path().join("App.tsx"), code).unwrap();
        f.host.install(source.path(), true).unwrap();
        f.host.enable("probe").unwrap();
        let events = f.host.events();
        f.registry.invoke(&Invocation::new("ext.probe.go")).unwrap();
        events.recv_timeout(WAIT).unwrap()
    }

    #[test]
    fn uninstalling_with_its_data_stops_a_page_that_keeps_writing() {
        // Disabled before or not: the page runs on for a moment in both cases.
        for disable in [false, true] {
            let f = fixture();
            let source = tempfile::tempdir().unwrap();
            let manifest = json!({
                "manifest_version": 1, "id": "probe", "name": "Probe", "version": "1.0.0",
                "entry": "App.tsx", "pages": [{ "id": "main", "title": "Main" }]
            });
            std::fs::write(source.path().join("manifest.json"), manifest.to_string()).unwrap();
            std::fs::write(
                source.path().join("App.tsx"),
                r#"import { mount, signal, Storage, Text } from "nsh";
                   const n = signal(0);
                   mount(() => <Text>{n() > 5 ? "writing" : "starting"}</Text>);
                   setInterval(() => { n.set(n() + 1); Storage.setItem("k", `secret${n()}`); }, 5);"#,
            )
            .unwrap();
            f.host.install(source.path(), false).unwrap();
            f.host.enable("probe").unwrap();
            let (mut app, connection) = open(&f.host, &Target::page("probe", "main"));
            app.wait_for("writing").unwrap();
            let dir = f.root.path().join("data/extension-data/probe");
            assert!(dir.exists());
            if disable {
                f.host.disable("probe").unwrap();
            }
            f.host.uninstall("probe", true).unwrap();
            assert!(!dir.exists());
            app.wait(Duration::from_millis(100)).unwrap();
            drop((app, connection));
            assert!(!dir.exists(), "disabled before: {disable}");
        }
    }

    #[test]
    fn a_command_after_a_crash_long_ago_runs() {
        let f = fixture();
        let code = r#"
            import { host, mount, Storage, View } from "nsh";
            import { Deck } from "deck/ui";
            host.on("deck.command", async () => {
              if (await Storage.getItem("crashed")) {
                await Deck.call("notifications.show", { title: "ran" });
                return;
              }
              await Storage.setItem("crashed", "yes");
              const all = [];
              // Not in the promise, which would only be rejected.
              setTimeout(() => { for (;;) all.push(new Array(10000).fill(all.length)); }, 0);
            });
            mount(() => <View />);
        "#;
        let events = f.host.events();
        run(&f, json!({ "notifications": true }), code);
        // Native Shell reports the exception first, then that it stopped the code.
        for _ in 0..2 {
            let event = events.recv_timeout(WAIT).unwrap();
            assert!(matches!(event, HostEvent::Failed { .. }), "{event:?}");
        }
        let go = Invocation::new("ext.probe.go");
        let refused = f.registry.invoke(&go).unwrap_err().to_string();
        assert!(refused.contains("a moment ago"), "{refused}");
        std::thread::sleep(Duration::from_millis(5100));
        f.registry.invoke(&go).unwrap();
        let event = events.recv_timeout(WAIT).unwrap();
        assert!(
            matches!(&event, HostEvent::Notify { title, .. } if title == "ran"),
            "{event:?}"
        );
    }

    #[test]
    fn a_background_that_only_fails_is_stopped_after_a_few_reports() {
        let f = fixture();
        let events = f.host.events();
        let code = r#"
            import { mount, View } from "nsh";
            let n = 0;
            setInterval(() => { throw new Error(`mishap ${n++}`); }, 1);
            mount(() => <View />);
        "#;
        run(&f, json!({}), code);
        let mut reports = Vec::new();
        while let Ok(event) = events.recv_timeout(Duration::from_secs(2)) {
            let HostEvent::Failed { message, .. } = event else {
                panic!("{event:?}");
            };
            reports.push(message);
        }
        assert_eq!(reports.len(), 6, "{reports:?}");
        assert!(reports[5].contains("too many errors"), "{reports:?}");
        assert!(!f.host.has_background("probe"));
    }

    #[test]
    fn the_sandbox_holds() {
        let f = fixture();
        // Each attempt says what refused it, so that a mistake in this code does not pass for a
        // refusal.
        let code = r#"
            import { host, mount, View } from "nsh";
            import { Deck } from "deck/ui";
            const attempt = async (f) => {
              try { await f(); return "allowed"; } catch (e) { return `${e.code ?? e.name}`; }
            };
            host.on("deck.command", async () => {
              const results = [
                await attempt(() => Deck.call("host.info")),
                await attempt(() => Deck.call("commands.invoke", { id: "ext.color-tools.random" })),
                await attempt(() => Deck.call("url.open", { url: "https://example.com" })),
                await attempt(() => fetch("https://example.com")),
                await attempt(() => host.call("shell", "id")),
                await attempt(() => (0, eval)("1")),
              ];
              await Deck.call("notifications.show", { title: "done", body: results.join("\n") });
            });
            mount(() => <View />);
        "#;
        let event = run(&f, json!({ "notifications": true }), code);
        let HostEvent::Notify { body, .. } = event else {
            panic!("{event:?}");
        };
        let results: Vec<_> = body.lines().collect();
        assert_eq!(results.len(), 6, "{body}");
        assert_eq!(results[..3], ["allowed", "denied", "denied"]);
        assert!(!results[3..].contains(&"allowed"), "{body}");
        println!("fetch, another host function, eval: {:?}", &results[3..]);
    }

    /// The `bundle.js` that `nsh build` made of two modules.
    #[test]
    fn a_bundle_of_nsh_build_runs_and_calls_the_app() {
        let f = fixture();
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/nsh-build");
        f.host.install(&source, false).unwrap();
        f.host.enable("built").unwrap();
        let (mut app, _connection) = open(&f.host, &Target::page("built", "main"));
        app.wait_for("page main").unwrap();
        app.press("Ask").unwrap();
        app.wait_for("version 1.0.0").unwrap();
    }

    #[test]
    fn broken_code_is_reported() {
        for (code, expected) in [
            ("const = 1;", "App.tsx"),
            ("throw new Error('at the start');", "at the start"),
            ("import x from './other'; x();", "other"),
        ] {
            let event = run(&fixture(), json!({}), code);
            assert!(
                matches!(&event, HostEvent::Failed { message, .. } if message.contains(expected)),
                "{event:?}"
            );
        }
    }
}
