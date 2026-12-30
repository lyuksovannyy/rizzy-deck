//! `ExtensionSurface` in a GPUI window without a display.
#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use deck_core::command::CommandRegistry;
use deck_core::paths::Paths;
use deck_ext::{BuiltIn, ExtError, ExtensionHost, ExtensionSurface, Target, color_tools};
#[cfg(feature = "tsx")]
use gpui_kit::Focusable;
use gpui_kit::prelude::*;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    AnyWindowHandle, Bounds, Entity, HeadlessAppContext, Point, WindowBounds, WindowOptions, px,
    size,
};

struct Fixture<'a> {
    cx: &'a mut HeadlessAppContext,
    window: AnyWindowHandle,
    surface: Entity<ExtensionSurface>,
}

fn show<'a>(cx: &'a mut HeadlessAppContext, host: &ExtensionHost, target: Target) -> Fixture<'a> {
    let opened = Rc::new(RefCell::new(None));
    cx.update(|cx| {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(600.), px(500.)),
            })),
            focus: false,
            show: false,
            ..WindowOptions::default()
        };
        let (host, opened) = (host.clone(), opened.clone());
        let opening = gpui_kit::open_window(options, cx, |window, cx| {
            cx.new(|cx| ExtensionSurface::new(host, target, window, cx))
        });
        cx.spawn(async move |_| *opened.borrow_mut() = Some(opening.await))
            .detach();
    });
    cx.run_until_parked();
    let (window, surface) = opened.borrow_mut().take().unwrap().unwrap();
    Fixture {
        cx,
        window,
        surface,
    }
}

impl Fixture<'_> {
    fn reload(&mut self) {
        let surface = self.surface.clone();
        self.cx
            .update_window(self.window, |_, window, cx| {
                surface.update(cx, |surface, cx| surface.reload(window, cx));
            })
            .unwrap();
    }

    #[cfg(feature = "tsx")]
    fn focus(&mut self) {
        let surface = self.surface.clone();
        self.cx
            .update_window(self.window, |_, window, cx| {
                surface.focus_handle(cx).focus(window, cx);
            })
            .unwrap();
    }

    #[cfg(feature = "tsx")]
    fn has_focus(&mut self) -> bool {
        let surface = self.surface.clone();
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                surface.focus_handle(cx).contains_focused(window, cx)
            })
            .unwrap()
    }

    /// Draws frames until `done`: the extension's engine runs in real time on its own thread.
    fn wait(&mut self, what: &str, done: impl Fn(&ExtensionSurface) -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            self.cx.run_until_parked();
            self.cx
                .update_window(self.window, |_, window, cx| window.render_frame(cx))
                .unwrap();
            if self.cx.update(|cx| done(self.surface.read(cx))) {
                return;
            }
            assert!(Instant::now() < end, "timed out: {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn host(root: &tempfile::TempDir) -> ExtensionHost {
    ExtensionHost::new(
        &Paths::with_root(root.path()),
        CommandRegistry::new(),
        &[color_tools::BUILT_IN, FRAGILE, WIDE],
    )
    .unwrap()
}

/// One test and one app: Native Shell sends to the main thread through a queue it ties to the first
/// GPUI app of the process, so views in a second app would hear nothing.
#[test]
#[cfg_attr(
    target_os = "macos",
    ignore = "fails on macOS: GPUI wants the main thread there, and tests run on others"
)]
fn surfaces() {
    let mut cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(gpui_kit::assets::Assets),
        // Nothing here looks at pixels, so no GPU is needed.
        || Ok(None),
    );
    cx.update(gpui_kit::init);
    it_follows_its_extension_being_disabled_and_enabled(&mut cx);
    a_page_that_does_not_exist_is_an_error(&mut cx);
    a_surface_is_nobody_who_listens(&mut cx);
    a_panic_of_a_built_in_page_is_an_error(&mut cx);
    it_is_as_large_as_the_app_is_drawn(&mut cx);
    #[cfg(feature = "tsx")]
    {
        it_survives_an_extension_that_stops_and_starts_again(&mut cx);
        a_page_stays_after_an_error_it_survives(&mut cx);
    }
}

mod fragile {
    use nsh_core::prelude::*;

    /// Draws first and panics a moment later, from a task.
    #[component]
    pub fn Fragile() -> impl IntoElement {
        spawn(async {
            timer(std::time::Duration::from_millis(50)).await;
            panic!("fell apart");
        });
        text("Hello")
    }
}

const FRAGILE: BuiltIn = BuiltIn {
    root: nsh_core::element::Root::of::<fragile::Fragile>,
    manifest: r#"{ "manifest_version": 1, "id": "fragile", "name": "Fragile", "version": "1.0.0",
         "entry": "fragile.tsx", "pages": [{ "id": "main", "title": "Fragile" }],
         "capabilities": { "clipboard": true },
         "palette": { "items": [
           { "id": "a", "title": "Copy", "action": { "type": "copy", "text": "x" } }] } }"#,
};

mod wide {
    use nsh_core::prelude::*;

    /// Tells through a panic that it has little room.
    #[component]
    pub fn Wide() -> impl IntoElement {
        effect(|| {
            let width = f32::from(nsh_core::element::window().width);
            assert!(width > 500.0, "no more than {width} points");
        });
        text("Hello")
    }
}

const WIDE: BuiltIn = BuiltIn {
    root: nsh_core::element::Root::of::<wide::Wide>,
    manifest: r#"{ "manifest_version": 1, "id": "wide", "name": "Wide", "version": "1.0.0",
         "entry": "wide.tsx", "pages": [{ "id": "main", "title": "Wide" }] }"#,
};

fn it_is_as_large_as_the_app_is_drawn(cx: &mut HeadlessAppContext) {
    let root = tempfile::tempdir().unwrap();
    let host = host(&root);
    let mut f = show(cx, &host, Target::page("wide", "main"));
    f.wait("start", ExtensionSurface::is_running);
    // Half as large again leaves two thirds of the 600 points.
    f.cx.update(|cx| {
        gpui_kit::component::Theme::global_mut(cx).font_size = px(24.);
        cx.refresh_windows();
    });
    f.wait("less room", |s| {
        s.error()
            .is_some_and(|e| e.contains("no more than 400 points"))
    });
    f.cx.update(|cx| gpui_kit::component::Theme::global_mut(cx).font_size = px(16.));
}

fn a_surface_is_nobody_who_listens(cx: &mut HeadlessAppContext) {
    let root = tempfile::tempdir().unwrap();
    let host = host(&root);
    let mut f = show(cx, &host, Target::page("color-tools", "main"));
    f.wait("start", ExtensionSurface::is_running);
    let row = host.query_palette("Copy").rows.remove(0);
    assert!(matches!(host.activate(&row), Err(ExtError::NobodyListens)));
    let _events = host.events();
    host.activate(&row).unwrap();
}

fn a_panic_of_a_built_in_page_is_an_error(cx: &mut HeadlessAppContext) {
    let root = tempfile::tempdir().unwrap();
    let host = host(&root);
    let mut f = show(cx, &host, Target::page("fragile", "main"));
    f.wait("start", ExtensionSurface::is_running);
    f.wait("the error", |s| {
        s.error().is_some_and(|e| e.contains("fell apart"))
    });
    f.reload();
    f.wait("the start", ExtensionSurface::is_running);
    // An old error is not the reason any more once the extension is off.
    f.wait("the error", |s| s.error().is_some());
    host.disable("fragile").unwrap();
    f.wait("the other reason", |s| {
        s.error().is_some_and(|e| e.contains("not enabled"))
    });
}

fn it_follows_its_extension_being_disabled_and_enabled(cx: &mut HeadlessAppContext) {
    let root = tempfile::tempdir().unwrap();
    let host = host(&root);
    let mut f = show(cx, &host, Target::page("color-tools", "main"));
    f.wait("start", ExtensionSurface::is_running);
    host.disable("color-tools").unwrap();
    f.wait("disabled", |s| {
        s.error().is_some_and(|e| e.contains("not enabled"))
    });
    host.enable("color-tools").unwrap();
    f.wait("enabled again", ExtensionSurface::is_running);
}

fn a_page_that_does_not_exist_is_an_error(cx: &mut HeadlessAppContext) {
    let root = tempfile::tempdir().unwrap();
    let host = host(&root);
    let mut f = show(cx, &host, Target::page("color-tools", "nope"));
    f.wait("the error", |s| {
        s.error().is_some_and(|e| e.contains("no page \"nope\""))
    });
}

/// Installs and enables an extension with one page and this code.
#[cfg(feature = "tsx")]
fn install(host: &ExtensionHost, id: &str, code: &str) {
    let folder = tempfile::tempdir().unwrap();
    let manifest = serde_json::json!({
        "manifest_version": 1, "id": id, "name": id, "version": "1.0.0",
        "entry": "App.tsx", "pages": [{ "id": "main", "title": "Main" }]
    });
    std::fs::write(folder.path().join("manifest.json"), manifest.to_string()).unwrap();
    std::fs::write(folder.path().join("App.tsx"), code).unwrap();
    host.install(folder.path(), false).unwrap();
    host.enable(id).unwrap();
}

#[cfg(feature = "tsx")]
fn it_survives_an_extension_that_stops_and_starts_again(cx: &mut HeadlessAppContext) {
    let root = tempfile::tempdir().unwrap();
    let host = host(&root);
    // It draws first and uses up its memory a moment later.
    install(
        &host,
        "shaky",
        r#"import { mount, Text } from "nsh";
           mount(() => <Text>Hello</Text>);
           const all = [];
           setTimeout(() => { for (;;) all.push(new Array(10000).fill(all.length)); }, 50);"#,
    );
    let mut f = show(cx, &host, Target::page("shaky", "main"));
    f.focus();
    f.wait("the error", |s| s.error().is_some());
    assert!(f.has_focus(), "the keyboard stays, so Tab reaches Reload");

    // The author mends the file and presses Reload.
    std::fs::write(
        host.directory().join("shaky/App.tsx"),
        r#"import { mount, Text } from "nsh"; mount(() => <Text>Hello</Text>);"#,
    )
    .unwrap();
    f.reload();
    f.wait("the start", ExtensionSurface::is_running);
    assert!(f.has_focus(), "the extension has the keyboard again");
}

#[cfg(feature = "tsx")]
fn a_page_stays_after_an_error_it_survives(cx: &mut HeadlessAppContext) {
    let root = tempfile::tempdir().unwrap();
    let host = host(&root);
    install(
        &host,
        "clumsy",
        r#"import { mount, Text } from "nsh";
           mount(() => <Text>Hello</Text>);
           let n = 0;
           setInterval(() => { throw new Error(`mishap ${n++}`); }, 20);"#,
    );
    let mut f = show(cx, &host, Target::page("clumsy", "main"));
    f.focus();
    f.wait("the warning", |s| {
        s.warning().is_some_and(|w| w.contains("mishap 0"))
    });
    std::thread::sleep(Duration::from_millis(100));
    f.wait("the page", |s| s.is_running() && s.error().is_none());
    assert!(f.has_focus(), "the keyboard is still in the extension");

    let surface = f.surface.clone();
    f.cx.update_window(f.window, |_, window, cx| {
        surface.update(cx, |surface, cx| surface.dismiss_warning(window, cx));
    })
    .unwrap();
    std::thread::sleep(Duration::from_millis(100));
    f.wait("quiet", |s| s.is_running() && s.warning().is_none());
    f.reload();
    f.wait("the warning of the new start", |s| s.warning().is_some());
}
