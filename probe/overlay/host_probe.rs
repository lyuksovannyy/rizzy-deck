//! Not for the program: what an overlay surface that is always there can do in a nested KWin. Run it through
//! crates/deck-input/tests/nested.sh only. No input is made: KWin is asked whose a point of the screen is.
use gpui_kit::layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions};
use gpui_kit::*;
use std::io::BufRead as _;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const CARD: (f32, f32, f32, f32) = (300.0, 200.0, 750.0, 480.0);

fn now() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_micros()
}

/// The application of the user, in a process of its own. Says when it gets and loses the keyboard.
struct Below;
impl Render for Below {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().bg(rgb(0x335577)).child("below")
    }
}

fn below() {
    gpui_kit::application().run(|cx| {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Fullscreen(Bounds::new(
                Point::default(),
                size(px(800.0), px(600.0)),
            ))),
            app_id: Some("probe-below".into()),
            ..Default::default()
        };
        cx.open_window(options, |window, cx| {
            let name = std::env::args().nth(2).unwrap_or("below".into());
            window.set_window_title(&name);
            cx.new(|cx| {
                cx.observe_window_activation(window, |_, window, _| {
                    println!("{} {}", now(), window.is_window_active());
                })
                .detach();
                Below
            })
        })
        .detach();
    });
}

struct Card {
    cards: Vec<(f32, f32, f32, f32)>,
    is_opaque: bool,
}
impl Render for Card {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let _ = self.is_opaque;
        div()
            .size_full()
            .children(self.cards.iter().map(|(x, y, w, h)| {
                div()
                    .absolute()
                    .left(px(*x))
                    .top(px(*y))
                    .w(px(*w))
                    .h(px(*h))
                    .rounded(px(12.0))
                    .bg(hsla(0.4, 0.1, 0.1, 0.9))
                    .text_color(white())
                    .overflow_hidden()
                    .children((0..14).map(|row| {
                        div()
                            .p(px(8.0))
                            .child(format!("Row {row} with a made-up text in it"))
                    }))
            }))
    }
}

fn layer(
    name: &str,
    keyboard: KeyboardInteractivity,
    full: bool,
    display: Option<DisplayId>,
) -> WindowOptions {
    let (w, h) = if full { (0.0, 0.0) } else { (CARD.2, CARD.3) };
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            Point::default(),
            size(px(w), px(h)),
        ))),
        titlebar: None,
        focus: keyboard != KeyboardInteractivity::None,
        display_id: display,
        kind: WindowKind::LayerShell(LayerShellOptions {
            namespace: name.into(),
            layer: Layer::Overlay,
            anchor: if full { Anchor::all() } else { Anchor::empty() },
            exclusive_zone: Some(px(-1.0)),
            keyboard_interactivity: keyboard,
            ..Default::default()
        }),
        window_background: WindowBackgroundAppearance::Transparent,
        inactive_frame_interval: None,
        low_power_frame_interval: None,
        ..Default::default()
    }
}

struct Kwin(
    zbus::blocking::Connection,
    deck_core::flume::Receiver<String>,
);
struct Say(deck_core::flume::Sender<String>);
#[zbus::interface(name = "org.deckprobe")]
impl Say {
    fn say(&self, text: String) {
        let _ = self.0.send(text);
    }
}

impl Kwin {
    fn new() -> Self {
        let (sender, texts) = deck_core::flume::unbounded();
        let bus = zbus::blocking::connection::Builder::session()
            .unwrap()
            .name("org.deckprobe")
            .unwrap()
            .serve_at("/probe", Say(sender))
            .unwrap()
            .build()
            .unwrap();
        Self(bus, texts)
    }

    fn run(&self, script: &str) -> String {
        static NUMBER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let name = format!(
            "probe{}",
            NUMBER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let file = std::env::temp_dir().join(format!("{name}-{}.js", std::process::id()));
        let text = format!(
            "function say(t) {{ callDBus('org.deckprobe', '/probe', 'org.deckprobe', 'Say', String(t)); }}\n\
             function name(w) {{ return w ? (w.resourceClass || '?') + '/' + (w.caption || w.resourceName || '') + '#' + String(w.internalId).slice(1, 5) : 'nobody'; }}\n\
             try {{ {script} }} catch (e) {{ say('error: ' + e); }}"
        );
        std::fs::write(&file, text).unwrap();
        let call = |path: &str, interface: &str, method: &str| {
            self.0
                .call_method(Some("org.kde.KWin"), path, Some(interface), method, &())
                .map(drop)
        };
        let reply = self
            .0
            .call_method(
                Some("org.kde.KWin"),
                "/Scripting",
                Some("org.kde.kwin.Scripting"),
                "loadScript",
                &(file.to_string_lossy(), name.as_str()),
            )
            .unwrap();
        let id: i32 = reply.body().deserialize().unwrap();
        call(
            &format!("/Scripting/Script{id}"),
            "org.kde.kwin.Script",
            "run",
        )
        .unwrap();
        let said = self
            .1
            .recv_timeout(Duration::from_secs(3))
            .unwrap_or_else(|_| "KWin said nothing".into());
        let _ = self.0.call_method(
            Some("org.kde.KWin"),
            "/Scripting",
            Some("org.kde.kwin.Scripting"),
            "unloadScript",
            &(name.as_str(),),
        );
        let _ = std::fs::remove_file(file);
        said
    }

    fn active(&self) -> String {
        self.run("say(name(workspace.activeWindow));")
    }

    /// Whose the pointer would be at these points.
    fn at(&self, points: &[(f32, f32)]) -> String {
        let points: Vec<_> = points.iter().map(|(x, y)| format!("[{x},{y}]")).collect();
        self.run(&format!(
            "let out = [];\n\
             for (const [x, y] of [{}]) {{ const w = workspace.windowAt({{ x: x, y: y }}, 1); out.push(x + ',' + y + ': ' + name(w[0])); }}\n\
             say(out.join('; '));",
            points.join(",")
        ))
    }
}

const PUT_BACK: &str = "workspace.activeWindow = workspace.stackingOrder.find(w => String(w.caption) == 'below'); say('done');";

/// When the application below got or lost the keyboard.
type Changes = Arc<Mutex<Vec<(u128, bool)>>>;

async fn pause(ms: u64, cx: &AsyncApp) {
    cx.background_executor()
        .timer(Duration::from_millis(ms))
        .await;
}

async fn drawn<V: Render>(window: WindowHandle<V>, cx: &mut AsyncApp) {
    let (sender, receiver) = deck_core::flume::bounded(1);
    window
        .update(cx, |_, window, cx| {
            window.on_next_frame(move |window, _| {
                window.on_next_frame(move |_, _| {
                    let _ = sender.send(());
                });
                window.refresh();
            });
            cx.notify();
        })
        .unwrap();
    receiver.recv_async().await.unwrap();
}

fn show(name: &str, mut times: Vec<f64>) {
    if times.is_empty() {
        return println!("{name}: never");
    }
    times.sort_by(f64::total_cmp);
    println!(
        "{name}: median {:.1} ms, least {:.1}, most {:.1} ({} times)",
        times[times.len() / 2],
        times[0],
        times[times.len() - 1],
        times.len()
    );
}

/// Waits until the application below says this, and how long after `since` it was.
async fn told(changes: &Changes, since: u128, wanted: bool, cx: &AsyncApp) -> Option<f64> {
    for _ in 0..200 {
        let found = changes
            .lock()
            .unwrap()
            .iter()
            .find(|(at, is)| *at >= since && *is == wanted)
            .map(|it| it.0);
        if let Some(at) = found {
            return Some((at - since) as f64 / 1000.0);
        }
        pause(5, cx).await;
    }
    None
}

fn region(window: &Window, cards: &[(f32, f32, f32, f32)]) {
    let rects: Vec<_> = cards
        .iter()
        .map(|(x, y, w, h)| Bounds::new(point(px(*x), px(*y)), size(px(*w), px(*h))))
        .collect();
    window.set_input_region(Some(&rects));
}

async fn run(kwin: Arc<Kwin>, changes: Changes, cx: &mut AsyncApp) {
    let points = [
        (10.0, 10.0),
        (CARD.0 + 50.0, CARD.1 + 50.0),
        (CARD.0 + CARD.2 + 20.0, CARD.1 + 50.0),
    ];
    let k = kwin.clone();
    let active = move |what: &str| println!("[{what}] has the keyboard: {}", k.active());
    pause(1500, cx).await;
    active("before");

    println!("\n== an always-present surface without the keyboard");
    let host = cx
        .update(|cx| {
            cx.open_window(
                layer("probe-host", KeyboardInteractivity::None, true, None),
                |window, cx| {
                    region(window, &[]);
                    cx.new(|_| Card {
                        cards: vec![],
                        is_opaque: false,
                    })
                },
            )
        })
        .await
        .unwrap();
    drawn(host, cx).await;
    pause(500, cx).await;
    host.update(cx, |_, window, _| {
        println!("{:?} at {}", window.viewport_size(), window.scale_factor())
    })
    .unwrap();
    active("host open, empty");
    println!("empty: {}", kwin.at(&points));
    host.update(cx, |view, window, cx| {
        view.cards = vec![CARD];
        region(window, &view.cards);
        cx.notify();
    })
    .unwrap();
    drawn(host, cx).await;
    pause(200, cx).await;
    println!("with a card: {}", kwin.at(&points));
    active("host with a card");
    host.update(cx, |_, window, _| window.activate_window())
        .unwrap();
    pause(500, cx).await;
    active("after activate_window on it");
    host.update(cx, |view, window, cx| {
        view.cards.clear();
        region(window, &[]);
        cx.notify();
    })
    .unwrap();
    drawn(host, cx).await;
    println!("empty again: {}", kwin.at(&points));

    let (mut kept, mut fresh) = (vec![], vec![]);
    for _ in 0..30 {
        let start = Instant::now();
        host.update(cx, |view, window, cx| {
            view.cards = vec![CARD];
            region(window, &view.cards);
            cx.notify();
        })
        .unwrap();
        drawn(host, cx).await;
        kept.push(start.elapsed().as_secs_f64() * 1e3);
        host.update(cx, |view, window, cx| {
            view.cards.clear();
            region(window, &[]);
            cx.notify();
        })
        .unwrap();
        pause(100, cx).await;
    }
    show("a card in the surface that is there", kept);
    for _ in 0..30 {
        let start = Instant::now();
        let window = cx
            .update(|cx| {
                cx.open_window(
                    layer("probe-new", KeyboardInteractivity::None, false, None),
                    |_, cx| {
                        cx.new(|_| Card {
                            cards: vec![(0.0, 0.0, CARD.2, CARD.3)],
                            is_opaque: false,
                        })
                    },
                )
            })
            .await
            .unwrap();
        drawn(window, cx).await;
        fresh.push(start.elapsed().as_secs_f64() * 1e3);
        window
            .update(cx, |_, window, _| window.remove_window())
            .unwrap();
        pause(100, cx).await;
    }
    show("the same card in a new window", fresh);

    println!("\n== the keyboard through a second, small window next to the surface");
    let (mut got, mut back) = (vec![], vec![]);
    for _ in 0..10 {
        let start = now();
        let helper = cx
            .update(|cx| {
                cx.open_window(
                    layer("probe-helper", KeyboardInteractivity::OnDemand, false, None),
                    |_, cx| {
                        cx.new(|_| Card {
                            cards: vec![],
                            is_opaque: false,
                        })
                    },
                )
            })
            .await
            .unwrap();
        got.extend(told(&changes, start, false, cx).await);
        pause(100, cx).await;
        let start = now();
        helper
            .update(cx, |_, window, _| window.remove_window())
            .unwrap();
        back.extend(told(&changes, start, true, cx).await);
        pause(100, cx).await;
    }
    show("the window below loses the keyboard after", got);
    show("and has it back after the helper closes", back);

    println!("\n== a second surface that is always there, empty, and may have the keyboard");
    let start = now();
    let greedy = cx
        .update(|cx| {
            cx.open_window(
                layer("probe-greedy", KeyboardInteractivity::OnDemand, true, None),
                |window, cx| {
                    region(window, &[]);
                    cx.new(|_| Card {
                        cards: vec![],
                        is_opaque: false,
                    })
                },
            )
        })
        .await
        .unwrap();
    println!(
        "the window below lost the keyboard to it: {:?}",
        told(&changes, start, false, cx).await
    );
    active("empty OnDemand surface open");
    greedy
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    pause(500, cx).await;
    active("it closed");

    println!("\n== the mode is changed on the surface that is there (patched library)");
    for (name, mode) in [
        ("on demand", KeyboardInteractivity::OnDemand),
        ("exclusive", KeyboardInteractivity::Exclusive),
    ] {
        let (mut got, mut back) = (vec![], vec![]);
        for turn in 0..10 {
            let start = now();
            host.update(cx, |_, window, _| window.set_keyboard_interactivity(mode))
                .unwrap();
            got.extend(told(&changes, start, false, cx).await);
            if turn == 0 {
                active(name);
                let is = host
                    .update(cx, |_, window, _| window.is_window_active())
                    .unwrap();
                println!("the surface says it is active: {is}");
            }
            pause(100, cx).await;
            let start = now();
            host.update(cx, |_, window, _| {
                window.set_keyboard_interactivity(KeyboardInteractivity::None)
            })
            .unwrap();
            let again = told(&changes, start, true, cx).await;
            if again.is_none() {
                active("back to none");
                let is = host
                    .update(cx, |_, window, _| window.is_window_active())
                    .unwrap();
                println!("the surface says it is active: {is}");
                // Does anything short of destroying it help?
                host.update(cx, |_, window, _| window.set_input_region(Some(&[])))
                    .unwrap();
                let start = now();
                let helper = cx
                    .update(|cx| {
                        cx.open_window(
                            layer("probe-helper", KeyboardInteractivity::OnDemand, false, None),
                            |_, cx| {
                                cx.new(|_| Card {
                                    cards: vec![],
                                    is_opaque: false,
                                })
                            },
                        )
                    })
                    .await
                    .unwrap();
                pause(200, cx).await;
                active("a helper opened");
                helper
                    .update(cx, |_, window, _| window.remove_window())
                    .unwrap();
                println!(
                    "back after a helper came and went: {:?} ms",
                    told(&changes, start, true, cx).await
                );
                active("the helper closed");
                let start = now();
                kwin.run(PUT_BACK);
                println!(
                    "back after a script: {:?} ms",
                    told(&changes, start, true, cx).await
                );
                active("a script put it back");
                // From here on without a helper in between.
                let mut scripted = vec![];
                for _ in 0..10 {
                    let start = now();
                    host.update(cx, |_, window, _| window.set_keyboard_interactivity(mode))
                        .unwrap();
                    got.extend(told(&changes, start, false, cx).await);
                    pause(100, cx).await;
                    host.update(cx, |_, window, _| {
                        window.set_keyboard_interactivity(KeyboardInteractivity::None)
                    })
                    .unwrap();
                    let start = now();
                    kwin.run(PUT_BACK);
                    scripted.extend(told(&changes, start, true, cx).await);
                    pause(100, cx).await;
                }
                show("taken, and given back by a script", scripted);
                // The surface is thrown away with the card, and a new empty one made behind it.
                let mut thrown = vec![];
                for _ in 0..10 {
                    let spare = cx
                        .update(|cx| {
                            cx.open_window(
                                layer("probe-spare", KeyboardInteractivity::None, true, None),
                                |window, cx| {
                                    region(window, &[]);
                                    cx.new(|_| Card {
                                        cards: vec![],
                                        is_opaque: false,
                                    })
                                },
                            )
                        })
                        .await
                        .unwrap();
                    drawn(spare, cx).await;
                    pause(100, cx).await;
                    let start = now();
                    spare
                        .update(cx, |_, window, _| window.set_keyboard_interactivity(mode))
                        .unwrap();
                    got.extend(told(&changes, start, false, cx).await);
                    pause(100, cx).await;
                    let start = now();
                    spare
                        .update(cx, |_, window, _| window.remove_window())
                        .unwrap();
                    thrown.extend(told(&changes, start, true, cx).await);
                    pause(100, cx).await;
                }
                show(
                    "a kept surface takes it, and is thrown away to give it back",
                    thrown,
                );
                active("at the end of this mode");
                break;
            }
            back.extend(again);
            pause(100, cx).await;
        }
        show(
            &format!("{name}: the window below loses the keyboard after"),
            got,
        );
        show(&format!("{name}: it has it back after \"none\""), back);
    }
    host.update(cx, |_, window, _| window.remove_window())
        .unwrap();
    pause(300, cx).await;
}

/// Whose the pointer is, which surface is above, and who gets the keyboard later.
async fn order(kwin: Arc<Kwin>, cx: &mut AsyncApp) {
    use KeyboardInteractivity::{None as Never, OnDemand};
    const SECOND: &str = "workspace.activeWindow = workspace.stackingOrder.find(w => String(w.caption).includes('second')); say('done');";
    let other = |name: &str| {
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["below", name])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::inherit())
            .spawn()
            .unwrap()
    };
    let host = async |name: &'static str, cx: &mut AsyncApp| {
        let host = cx
            .update(|cx| {
                cx.open_window(layer(name, Never, true, None), move |window, cx| {
                    window.set_window_title(name);
                    region(window, &[]);
                    cx.new(|_| Card {
                        cards: vec![],
                        is_opaque: false,
                    })
                })
            })
            .await
            .unwrap();
        drawn(host, cx).await;
        host
    };
    let put = |host: WindowHandle<Card>, cards: Vec<(f32, f32, f32, f32)>, cx: &mut AsyncApp| {
        host.update(cx, |view, window, cx| {
            region(window, &cards);
            view.cards = cards;
            cx.notify();
        })
        .unwrap();
    };
    let points = [
        (10.0, 10.0),
        (CARD.0 + 50.0, CARD.1 + 50.0),
        (CARD.0 + CARD.2 + 20.0, CARD.1 + 50.0),
    ];
    pause(1200, cx).await;

    println!("== whose a point is");
    let one = host("probe-one", cx).await;
    pause(300, cx).await;
    println!("empty: {}", kwin.at(&points));
    put(one, vec![CARD], cx);
    pause(300, cx).await;
    println!("one card: {}", kwin.at(&points));
    let folder = std::path::PathBuf::from(std::env::args().nth(2).unwrap());
    let look = async |name: &str, cx: &mut AsyncApp| {
        let file = folder.join(name);
        cx.background_spawn(async move {
            let home = tempfile::tempdir().unwrap();
            let capture =
                deck_capture::Capture::new(&deck_core::paths::Paths::with_root(home.path()));
            match capture.still(
                &deck_capture::StillRequest::default(),
                Duration::from_secs(10),
            ) {
                Ok(still) => {
                    let frame = &still.frame;
                    let mut pixels: Vec<u8> = frame.rows(0).flatten().copied().collect();
                    for pixel in pixels.as_chunks_mut::<4>().0 {
                        pixel.swap(0, 2);
                    }
                    image::RgbaImage::from_raw(frame.width(), frame.height(), pixels)
                        .unwrap()
                        .save(&file)
                        .unwrap();
                }
                Err(error) => println!("no picture: {error}"),
            }
        })
        .await;
    };
    look("one.png", cx).await;
    put(one, vec![CARD, (0.0, 0.0, 60.0, 60.0)], cx);
    pause(200, cx).await;
    println!("and one in the corner: {}", kwin.at(&points));
    put(one, vec![], cx);
    one.update(cx, |_, window, _| window.set_input_region(None))
        .unwrap();
    pause(200, cx).await;
    println!(
        "the check: with the whole surface as its region: {}",
        kwin.at(&points)
    );
    put(one, vec![], cx);

    println!("== two surfaces, the older one is given the keyboard");
    let two = host("probe-two", cx).await;
    let stack = "say(workspace.stackingOrder.map(w => name(w)).join(' < '));";
    println!("one, then two: {}", kwin.run(stack));
    one.update(cx, |_, window, _| {
        window.set_keyboard_interactivity(OnDemand)
    })
    .unwrap();
    pause(200, cx).await;
    println!("one has the keyboard: {}", kwin.run(stack));
    println!("active: {}", kwin.active());
    two.update(cx, |_, window, _| {
        window.set_keyboard_interactivity(OnDemand)
    })
    .unwrap();
    pause(200, cx).await;
    println!("then two: {}; active: {}", kwin.run(stack), kwin.active());
    for host in [one, two] {
        host.update(cx, |_, window, _| window.remove_window())
            .unwrap();
    }
    pause(300, cx).await;
    println!("both gone: {}", kwin.active());

    println!("== the application the user was in is closed after a card was shown");
    for way in ["none and a script", "thrown away"] {
        let host = host("probe-host", cx).await;
        let mut second = other("second");
        pause(1500, cx).await;
        println!(
            "[{way}] there are: {}, ended: {:?}",
            kwin.run(stack),
            second.try_wait()
        );
        kwin.run(SECOND);
        pause(200, cx).await;
        println!("[{way}] at first: {}", kwin.active());
        host.update(cx, |_, window, _| {
            window.set_keyboard_interactivity(OnDemand)
        })
        .unwrap();
        pause(200, cx).await;
        println!("[{way}] a card: {}", kwin.active());
        if way == "thrown away" {
            host.update(cx, |_, window, _| window.remove_window())
                .unwrap();
        } else {
            host.update(cx, |_, window, _| window.set_keyboard_interactivity(Never))
                .unwrap();
            kwin.run(SECOND);
        }
        pause(300, cx).await;
        println!("[{way}] the card closed: {}", kwin.active());
        second.kill().unwrap();
        second.wait().unwrap();
        pause(500, cx).await;
        println!(
            "[{way}] the second application ended, \"below\" is still there: {}",
            kwin.active()
        );
        println!("[{way}] there are: {}", kwin.run(stack));
        if way != "thrown away" {
            host.update(cx, |_, window, _| window.remove_window())
                .unwrap();
            kwin.run(PUT_BACK);
            pause(200, cx).await;
        }
    }
}

/// One surface for each screen, while screens come and go.
async fn screens(kwin: Arc<Kwin>, cx: &mut AsyncApp) {
    pause(1000, cx).await;
    let _seen = cx.update(|cx| {
        cx.observe_displays(|event, cx| {
            println!("   event: {event:?}; {} displays", cx.displays().len());
        })
    });
    let list = |cx: &mut AsyncApp| {
        cx.update(|cx| {
            cx.displays()
                .iter()
                .map(|it| (it.id(), it.uuid().ok(), it.bounds()))
                .collect::<Vec<_>>()
        })
    };
    let open = async |id: DisplayId, cx: &mut AsyncApp| {
        cx.update(|cx| {
            cx.open_window(
                layer("probe-host", KeyboardInteractivity::None, true, Some(id)),
                move |window, cx| {
                    region(window, &[]);
                    cx.new(|cx| {
                        cx.on_release(move |_, _| println!("   the surface on {id:?} was closed"))
                            .detach();
                        Card {
                            cards: vec![CARD],
                            is_opaque: false,
                        }
                    })
                },
            )
        })
        .await
        .unwrap()
    };
    let doctor = |what: &str| {
        assert!(std::env::var("XDG_RUNTIME_DIR").unwrap().contains("/d"));
        assert_eq!(std::env::var("WAYLAND_DISPLAY").unwrap(), "wayland-deck");
        let out = std::process::Command::new("kscreen-doctor")
            .arg(what)
            .env("KSCREEN_BACKEND_INPROCESS", "1")
            .output()
            .unwrap();
        println!(
            "kscreen-doctor {what}: {} {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
                .lines()
                .last()
                .unwrap_or_default()
        );
    };
    let mut hosts = vec![];
    for (id, uuid, bounds) in list(cx) {
        println!("{id:?} {uuid:?} {bounds:?}");
        let host = open(id, cx).await;
        drawn(host, cx).await;
        host.update(cx, |_, window, _| {
            println!(
                "   {:?} at {}",
                window.viewport_size(),
                window.scale_factor()
            )
        })
        .unwrap();
        hosts.push(host);
    }
    let layers = "say(workspace.stackingOrder.filter(w => w.layer >= 11 || String(w.resourceName).includes('probe')).map(w => name(w) + ' ' + w.output.name + ' ' + w.frameGeometry.width + 'x' + w.frameGeometry.height).join('; '));";
    println!("KWin has: {}", kwin.run(layers));
    for what in [
        "output.Virtual-1.scale.1.5",
        "output.Virtual-1.disable",
        "output.Virtual-1.enable",
    ] {
        doctor(what);
        pause(1500, cx).await;
        println!("KWin has: {}", kwin.run(layers));
        for host in &hosts {
            let is = host.update(cx, |_, window, _| {
                (window.viewport_size(), window.scale_factor())
            });
            println!("   a surface: {:?}", is.ok());
        }
    }
    for (id, ..) in list(cx) {
        println!("now there: {id:?}");
    }
}

/// The real palette in the surface that is there, against its window of today.
fn palette() {
    use rizzy_deck::palette::PaletteView;
    use rizzy_deck::services::Request;
    use rizzy_deck::services::headless::Headless;
    struct Host(Option<Entity<PaletteView>>);
    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().children(self.0.clone().map(|view| {
                div()
                    .absolute()
                    .left(px(CARD.0))
                    .top(px(CARD.1))
                    .w(px(CARD.2))
                    .h(px(CARD.3))
                    .child(view)
            }))
        }
    }
    let folder = tempfile::tempdir().unwrap();
    let app = Headless::start(&folder.path().join("deck")).unwrap();
    let (services, requests) = (app.services.clone(), app.requests.clone());
    gpui_kit::application()
        .with_assets(rizzy_deck::assets::Assets)
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx| {
            rizzy_deck::app::install(services.clone(), requests, cx);
            cx.spawn(async move |cx| {
                pause(1500, cx).await;
                let inner = std::rc::Rc::new(std::cell::RefCell::new(None));
                let slot = inner.clone();
                let host = cx
                    .update(|cx| {
                        cx.open_window(
                            layer("probe-host", KeyboardInteractivity::None, true, None),
                            move |window, cx| {
                                region(window, &[]);
                                let view = cx.new(|_| Host(None));
                                *slot.borrow_mut() = Some(view.clone());
                                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
                            },
                        )
                    })
                    .await
                    .unwrap();
                let inner = inner.borrow().clone().unwrap();
                drawn(host, cx).await;
                let (mut kept, mut again, mut fresh) = (vec![], vec![], vec![]);
                let mut last = None;
                for turn in 0..40 {
                    let start = Instant::now();
                    host.update(cx, |_, window, cx| {
                        let view = match (turn >= 20).then(|| last.clone()).flatten() {
                            Some(view) => view,
                            None => cx.new(|cx| PaletteView::new(window, cx)),
                        };
                        last = Some(view.clone());
                        inner.update(cx, |host, cx| {
                            host.0 = Some(view);
                            cx.notify();
                        });
                        region(window, &[CARD]);
                    })
                    .unwrap();
                    drawn(host, cx).await;
                    if turn < 20 { &mut kept } else { &mut again }
                        .push(start.elapsed().as_secs_f64() * 1e3);
                    host.update(cx, |_, window, cx| {
                        region(window, &[]);
                        inner.update(cx, |host, cx| {
                            host.0 = None;
                            cx.notify();
                        });
                    })
                    .unwrap();
                    pause(150, cx).await;
                }
                show(
                    "the real palette, made anew, in the surface that is there",
                    kept,
                );
                show("the real palette, kept from the last time", again);
                for _ in 0..20 {
                    let start = Instant::now();
                    services.request(Request::ShowPalette);
                    let window = loop {
                        let found = cx.update(|cx| {
                            cx.windows()
                                .into_iter()
                                .filter_map(|it| it.downcast::<gpui_kit::base::Root>())
                                .find(|it| it.window_id() != host.window_id())
                        });
                        match found {
                            Some(found) => break found,
                            None => pause(1, cx).await,
                        }
                    };
                    drawn(window, cx).await;
                    fresh.push(start.elapsed().as_secs_f64() * 1e3);
                    services.request(Request::HidePalette);
                    pause(250, cx).await;
                }
                show("the palette of today, in a window of its own", fresh);
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
}

fn main() {
    assert!(
        std::env::var("DECK_NESTED").is_ok(),
        "only in the nested session"
    );
    let mode = std::env::args().nth(1).unwrap_or_default();
    match mode.as_str() {
        "below" => return below(),
        "palette" => return palette(),
        _ => {}
    }
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("below")
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let changes = Changes::default();
    let (lines, theirs) = (
        std::io::BufReader::new(child.stdout.take().unwrap()).lines(),
        changes.clone(),
    );
    std::thread::spawn(move || {
        for line in lines.map_while(Result::ok) {
            if let Some((at, is)) = line.split_once(' ')
                && let (Ok(at), Ok(is)) = (at.parse(), is.parse())
            {
                theirs.lock().unwrap().push((at, is));
            }
        }
    });
    let kwin = Arc::new(Kwin::new());
    gpui_kit::application()
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx| {
            cx.spawn(async move |cx| {
                if mode == "screens" {
                    screens(kwin, cx).await;
                } else if mode == "order" {
                    order(kwin, cx).await;
                } else {
                    run(kwin, changes, cx).await;
                }
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    let _ = child.kill();
    let _ = child.wait();
}
