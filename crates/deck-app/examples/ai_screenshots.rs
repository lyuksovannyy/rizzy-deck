//! Renders the AI page and the palette's answers to PNG files without opening a window.
//!
//! ```sh
//! cargo run -p rizzy-deck --example ai_screenshots -- docs/screenshots
//! ```
//!
//! The services are real, in a temporary directory. The answers come from a script in place of the
//! claude program, so nothing is asked of a model.

#[cfg(not(unix))]
fn main() {
    eprintln!("The script that stands in for a model needs a Unix shell.");
}

#[cfg(unix)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    unix::main()
}

#[cfg(unix)]
mod unix {
    use deck_ai::{AiSettings, Conversation, Detector, Message, Registry, Secrets, Turn};
    use deck_core::accent::Accent;
    use deck_core::settings::{Appearance, Theme};
    use gpui_kit::base::Root;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{
        AnyWindowHandle, App, AppContext as _, HeadlessAppContext, Pixels, Render, Size, Window,
        px, size,
    };
    use rizzy_deck::assets::Assets;
    use rizzy_deck::pages::ai::hub::{Place, hub};
    use rizzy_deck::palette::PaletteView;
    use rizzy_deck::services::headless::Headless;
    use rizzy_deck::services::{Backends, ServiceError, ServiceId};
    use rizzy_deck::shell::MainWindow;
    use rizzy_deck::{app, mod_key, pages};
    use std::error::Error;
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::Duration;

    type Fallible<T = ()> = Result<T, Box<dyn Error>>;

    const PALETTE: Size<Pixels> = size(px(750.0), px(480.0));
    const WINDOW: Size<Pixels> = size(px(1080.0), px(720.0));
    /// The page is 350 design pixels wide in it.
    const NARROW: Size<Pixels> = size(px(410.0), px(640.0));
    const QUESTION: &str = "How do I mount a drive when the computer starts?";

    pub fn main() -> Fallible {
        let out = std::env::args_os()
            .nth(1)
            .map_or_else(|| "docs/screenshots".into(), PathBuf::from);
        std::fs::create_dir_all(&out)?;

        let mut stage = Stage::new(&out, Start::Empty)?;
        stage.shoot_page("ai-empty", WINDOW, |_| Ok(()))?;

        let mut stage = Stage::new(&out, Start::Nothing)?;
        stage.shoot_page("ai-no-provider", WINDOW, |_| Ok(()))?;

        let mut stage = Stage::new(&out, Start::Broken)?;
        stage.shoot_page("ai-unavailable", WINDOW, |_| Ok(()))?;
        stage.shoot_palette("ai-palette-unavailable", QUESTION, |_| Ok(()))?;

        let mut stage = Stage::new(&out, Start::Conversations)?;
        stage.shoot_page("ai-chat", WINDOW, |scene| scene.ask(QUESTION, 2))?;
        stage.shoot_page("ai-activity", WINDOW, |scene| {
            scene.click(("activity", 1_usize))?;
            scene.wait(5)?;
            scene.press("pageup")?;
            scene.wait(5)
        })?;
        stage.shoot_page("ai-narrow", NARROW, |_| Ok(()))?;
        stage.shoot_page("ai-narrow-list", NARROW, |scene| {
            scene.click("ai-show-list")
        })?;
        stage.shoot_page("ai-provider-picker", WINDOW, |scene| {
            scene.click("ai-provider")
        })?;
        stage.shoot_page("ai-model-picker", WINDOW, |scene| {
            scene.click("ai-model")?;
            scene.wait(20)
        })?;
        stage.shoot_page("ai-delete", WINDOW, |scene| {
            scene.click("ai-list")?;
            scene.press("delete")?;
            scene.wait(20)
        })?;
        stage.shoot_page("ai-rename", WINDOW, |scene| {
            scene.click("ai-list")?;
            scene.press("f2")
        })?;
        stage.shoot_page("ai-list-menu", WINDOW, |scene| scene.click("ai-more"))?;
        stage.shoot_page("ai-edit-narrow", NARROW, |scene| scene.press("up"))?;
        stage.look(Theme::Dark, Accent::Purple, 1.0)?;
        stage.shoot_page("ai-chat-purple", WINDOW, |_| Ok(()))?;
        stage.look(Theme::Light, Accent::Blue, 1.0)?;
        stage.shoot_page("ai-chat-light", WINDOW, |_| Ok(()))?;
        stage.look(Theme::Dark, Accent::Green, 1.0)?;
        stage.shoot_page("ai-streaming", WINDOW, |scene| {
            scene.press(mod_key!("n"))?;
            scene.type_text("Tell me a story, I can wait")?;
            scene.press("enter")?;
            scene.wait(40)
        })?;
        stage.shoot_page("ai-tooltip", WINDOW, |scene| {
            scene.act(|window, cx| window.hover("ai-new", cx))?;
            scene.wait(30)
        })?;
        stage.shoot_page("ai-error", WINDOW, |scene| {
            scene.press(mod_key!("n"))?;
            scene.type_text("This will fail")?;
            scene.press("enter")?;
            scene.wait(40)
        })?;
        stage.shoot_page("ai-providers", WINDOW, |scene| {
            scene.go(Place::Providers(None))
        })?;
        stage.shoot_page("ai-default-model", WINDOW, |scene| {
            scene.go(Place::Providers(None))?;
            scene.click("ai-default-model")?;
            scene.wait(20)
        })?;
        stage.shoot_page("ai-default-provider-narrow", NARROW, |scene| {
            scene.go(Place::Providers(None))?;
            scene.click("ai-default-provider")?;
            scene.wait(20)
        })?;
        stage.shoot_page("ai-provider-settings", WINDOW, |scene| {
            scene.go(Place::Providers(Some("claude".into())))?;
            scene.click("test-provider")?;
            scene.wait(40)
        })?;
        stage.shoot_page("ai-provider-key", WINDOW, |scene| {
            scene.go(Place::Providers(Some("openai".into())))
        })?;
        stage.shoot_page("ai-providers-narrow", NARROW, |scene| {
            scene.go(Place::Providers(Some("openai".into())))
        })?;
        stage.shoot_page("ai-new-provider", WINDOW, |scene| {
            scene.go(Place::Providers(None))?;
            scene.click("add-provider")?;
            scene.press("down")?;
            scene.press("enter")
        })?;
        stage.shoot_page("ai-new-command-narrow", NARROW, |scene| {
            scene.go(Place::Providers(None))?;
            scene.act(|window, cx| {
                let down = gpui_kit::point(px(0.0), px(-400.0));
                window.scroll("ai-providers", gpui_kit::ScrollDelta::Pixels(down), cx);
            })?;
            scene.click("add-provider")?;
            scene.press("down")?;
            scene.press("down")?;
            scene.press("enter")?;
            scene.wait(5)?;
            scene.click("output-format")
        })?;
        stage.shoot_page("ai-add-provider", WINDOW, |scene| {
            scene.go(Place::Providers(None))?;
            scene.click("add-provider")
        })?;
        stage.shoot_palette("ai-palette", QUESTION, |_| Ok(()))?;
        stage.shoot_palette("ai-palette-retry", QUESTION, |scene| {
            scene.press(mod_key!("shift-r"))
        })?;
        stage.shoot_palette("ai-palette-waiting", "Say nothing, be silent", |_| Ok(()))?;

        // On its own: with a key, a question would go to a real server.
        let mut stage = Stage::new(&out, Start::Empty)?;
        stage.shoot_page("ai-key-saved", WINDOW, |scene| {
            scene.go(Place::Providers(Some("openai".into())))?;
            scene.click("field-key")?;
            scene.type_text("not-a-real-key")?;
            scene.press("enter")?;
            scene.wait(20)
        })?;
        println!("{}", out.display());
        Ok(())
    }

    enum Start {
        /// With claude and no conversations.
        Empty,
        /// Without any program or key.
        Nothing,
        /// The service does not start.
        Broken,
        /// With some conversations.
        Conversations,
    }

    /// An application and what draws it.
    struct Stage {
        cx: HeadlessAppContext,
        app: Headless,
        out: PathBuf,
        _folder: tempfile::TempDir,
    }

    impl Stage {
        fn new(out: &Path, start: Start) -> Fallible<Self> {
            let folder = tempfile::tempdir()?;
            let bin = folder.path().join("bin");
            std::fs::create_dir(&bin)?;
            if !matches!(start, Start::Nothing) {
                let program = bin.join("claude");
                std::fs::write(&program, include_str!("../tests/fixtures/ai/claude.sh"))?;
                std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755))?;
            }
            let mut app = Headless::prepare(&folder.path().join("home"))?;
            if matches!(start, Start::Conversations) {
                conversations(&app)?;
            }
            let (paths, settings) = (app.services.paths.clone(), app.services.settings.clone());
            let broken = matches!(start, Start::Broken);
            let backends = Backends {
                ai: Some(Arc::new(move || {
                    if broken {
                        let problem = "The settings of the providers cannot be read.";
                        let error = ServiceError::unavailable(ServiceId::Ai, problem);
                        return Err(error.with_fix(
                            "Correct the [ai] section of settings.toml, then start rizzy-deck again.",
                        ));
                    }
                    let secrets = Secrets::with_env(&paths, |_| None);
                    let detector = Detector::with_dirs([bin.clone()]);
                    let settings: AiSettings = settings.get();
                    Ok(Registry::with_parts(&paths, settings, secrets, detector))
                })),
                ..app.backends()
            };
            app.run(backends)?;
            let mut cx = HeadlessAppContext::with_platform(
                gpui_kit::platform::current_platform(true).text_system(),
                Arc::new(Assets),
                gpui_kit::platform::current_headless_renderer,
            );
            cx.allow_parking();
            let (services, requests) = (app.services.clone(), app.requests.clone());
            cx.update(|cx| app::install(services, requests, cx));
            let mut stage = Self {
                cx,
                app,
                out: out.to_owned(),
                _folder: folder,
            };
            stage.look(Theme::Dark, Accent::Green, 1.0)?;
            Ok(stage)
        }

        fn look(&mut self, theme: Theme, accent: Accent, ui_scale: f64) -> Fallible {
            self.app.services.settings.set(&Appearance {
                theme,
                accent,
                ui_scale,
                glass: false,
                ..Appearance::default()
            })?;
            self.cx.run_until_parked();
            Ok(())
        }

        fn shoot_page(
            &mut self,
            name: &str,
            size: Size<Pixels>,
            act: impl FnOnce(&mut Scene) -> Fallible,
        ) -> Fallible {
            self.cx
                .update(|cx| hub(cx).update(cx, |hub, cx| hub.go(Place::Chat, cx)));
            let page = pages::find("ai").ok_or("no AI page")?;
            let window = self.open(size, move |window, cx| MainWindow::new(page, window, cx))?;
            // The shell does this when it opens the window.
            self.cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                let hub = hub(cx);
                hub.update(cx, |hub, cx| hub.want_focus(cx));
            })?;
            self.shoot(name, window, act)
        }

        fn shoot_palette(
            &mut self,
            name: &str,
            question: &str,
            act: impl FnOnce(&mut Scene) -> Fallible,
        ) -> Fallible {
            let mut palette = None;
            let window = {
                let palette = &mut palette;
                let window = self.cx.open_window(PALETTE, |window, cx| {
                    let view = cx.new(|cx| PaletteView::new(window, cx));
                    *palette = Some(view.clone());
                    cx.new(|cx| Root::new(view, window, cx))
                })?;
                AnyWindowHandle::from(window)
            };
            let palette = palette.ok_or("no palette")?;
            self.cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                palette.update(cx, |palette, cx| {
                    palette.focus(window, cx);
                    palette.set_query(&format!("@ {question}"), window, cx);
                });
                window.render_frame(cx);
            })?;
            self.shoot(name, window, |scene| {
                scene.wait(5)?;
                scene.press("enter")?;
                scene.wait(40)?;
                act(scene)
            })
        }

        fn open<V: Render>(
            &mut self,
            size: Size<Pixels>,
            build: impl FnOnce(&mut Window, &mut gpui_kit::Context<V>) -> V + 'static,
        ) -> Fallible<AnyWindowHandle> {
            let window = self.cx.open_window(size, |window, cx| {
                let view = cx.new(|cx| build(window, cx));
                cx.new(|cx| Root::new(view, window, cx))
            })?;
            Ok(window.into())
        }

        fn shoot(
            &mut self,
            name: &str,
            window: AnyWindowHandle,
            act: impl FnOnce(&mut Scene) -> Fallible,
        ) -> Fallible {
            let mut scene = Scene {
                cx: &mut self.cx,
                window,
            };
            scene.wait(10)?;
            act(&mut scene)?;
            scene.wait(15)?;
            let image = self.cx.capture_screenshot(window)?;
            image.save(self.out.join(format!("{name}.png")))?;
            self.cx
                .update_window(window, |_, window, _| window.remove_window())?;
            self.cx.run_until_parked();
            Ok(())
        }
    }

    /// An open window to do something in.
    struct Scene<'a> {
        cx: &'a mut HeadlessAppContext,
        window: AnyWindowHandle,
    }

    impl Scene<'_> {
        fn act(&mut self, act: impl FnOnce(&mut Window, &mut App)) -> Fallible {
            self.cx.update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                act(window, cx);
                window.render_frame(cx);
            })?;
            self.cx.run_until_parked();
            Ok(())
        }

        /// Lets this many moments of 20 ms pass.
        fn wait(&mut self, moments: u32) -> Fallible {
            for _ in 0..moments {
                std::thread::sleep(Duration::from_millis(20));
                self.cx.advance_clock(Duration::from_millis(50));
                self.act(|_, _| {})?;
            }
            Ok(())
        }

        fn click(&mut self, id: impl Into<gpui_kit::ElementId>) -> Fallible {
            let id = id.into();
            self.act(|window, cx| window.click(id, cx))
        }

        fn press(&mut self, key: &str) -> Fallible {
            self.act(|window, cx| window.press(key, cx))
        }

        fn type_text(&mut self, text: &str) -> Fallible {
            self.act(|window, cx| window.input(text, cx))
        }

        fn go(&mut self, place: Place) -> Fallible {
            self.act(|_, cx| hub(cx).update(cx, |hub, cx| hub.go(place, cx)))
        }

        fn ask(&mut self, text: &str, turns: usize) -> Fallible {
            self.type_text(text)?;
            self.press("enter")?;
            for _ in 0..200 {
                self.wait(1)?;
                let done = self.cx.update(|cx| {
                    let session = hub(cx).read(cx).current().clone();
                    let session = session.read(cx);
                    session.turns().len() == turns && !session.is_answering()
                });
                if done {
                    return Ok(());
                }
            }
            Err("there was no answer".into())
        }
    }

    /// Writes some conversations of the last days.
    fn conversations(app: &Headless) -> Fallible {
        const MINUTE: u64 = 60_000;
        for (age, question) in [
            (12, "Regular expression for ISO dates"),
            (95, "Explain the borrow checker to a C programmer"),
            (300, "Names for a small synthesizer"),
            (1500, "Convert this shell script to fish"),
            (3000, "What does HTTP status 418 mean?"),
            (
                9000,
                "Draft an invitation to the release party on Friday evening",
            ),
            (26000, "Compare zstd and brotli for static files"),
        ] {
            let mut conversation = Conversation::new();
            conversation.push_user(question);
            conversation.push(Turn::new(Message::assistant("Here is a short answer.")));
            conversation.updated_ms -= age * MINUTE;
            app.services.ai.conversations().save(&conversation)?;
        }
        Ok(())
    }
}
