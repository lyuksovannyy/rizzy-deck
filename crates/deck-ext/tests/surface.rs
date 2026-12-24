//! `ExtensionSurface` in a GPUI window without a display.
#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use deck_core::command::CommandRegistry;
use deck_core::paths::Paths;
use deck_ext::{ExtensionHost, ExtensionSurface, Target, color_tools};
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
        &[color_tools::BUILT_IN],
    )
    .unwrap()
}

/// One test and one app: Native Shell sends to the main thread through a queue it ties to the first
/// GPUI app of the process, so views in a second app would hear nothing.
#[test]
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
    #[cfg(feature = "tsx")]
    it_survives_an_error_and_starts_again(&mut cx);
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

#[cfg(feature = "tsx")]
fn it_survives_an_error_and_starts_again(cx: &mut HeadlessAppContext) {
    let root = tempfile::tempdir().unwrap();
    let host = host(&root);
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(
        folder.path().join("manifest.json"),
        r#"{ "manifest_version": 1, "id": "shaky", "name": "Shaky", "version": "1.0.0",
             "entry": "App.tsx", "pages": [{ "id": "main", "title": "Shaky" }] }"#,
    )
    .unwrap();
    // It draws first and fails a moment later.
    std::fs::write(
        folder.path().join("App.tsx"),
        r#"import { mount, Text } from "nsh";
           mount(() => <Text>Hello</Text>);
           setTimeout(() => { throw new Error("out of the blue"); }, 50);"#,
    )
    .unwrap();
    host.install(folder.path(), false).unwrap();
    host.enable("shaky").unwrap();
    let mut f = show(cx, &host, Target::page("shaky", "main"));
    f.focus();
    f.wait("the error", |s| {
        s.error().is_some_and(|e| e.contains("out of the blue"))
    });
    assert!(f.has_focus(), "the keyboard stays, so Tab reaches Reload");

    // The author mends the file and presses Reload.
    std::fs::write(
        host.directory().join("shaky/App.tsx"),
        r#"import { mount, Text } from "nsh"; mount(() => <Text>Hello</Text>);"#,
    )
    .unwrap();
    let surface = f.surface.clone();
    f.cx.update_window(f.window, |_, window, cx| {
        surface.update(cx, |surface, cx| surface.reload(window, cx));
    })
    .unwrap();
    f.wait("the start", ExtensionSurface::is_running);
    assert!(f.has_focus(), "the extension has the keyboard again");
}
