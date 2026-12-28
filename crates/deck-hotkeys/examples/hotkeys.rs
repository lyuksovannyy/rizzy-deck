//! Registers shortcuts and prints what happens to them.
//!
//! ```text
//! hotkeys [options] [ID=SHORTCUT...]     default: one=Meta+Ctrl+F9 two=Meta+Ctrl+F10
//!   --backend KIND    use only this backend: portal, x11, ... (can be repeated)
//!   --app-id ID       the app id for the portal
//!   --desktop-entry   create a hidden desktop entry for the app id if it has none
//!   --state-dir DIR   where to remember what the desktop has
//!   --more            also with Ctrl, Shift, Alt or Meta held
//!   --capture         record a shortcut first and register it as "recorded"
//!   --raw             also print every key and button
//!   --settings        open the desktop's settings for the shortcuts
//!   --seconds N       stop after N seconds instead of at Ctrl+C
//!   --forget          remove the shortcuts from the desktop's list at the end
//! ```

use deck_core::shortcut::{Shortcut, share_out};
use deck_hotkeys::{
    BackendKind, CaptureOptions, DesktopEntry, HotkeyConfig, HotkeyManager, HotkeySpec,
    HotkeyStatus,
};
use std::error::Error;
use std::time::{Duration, Instant};

struct Log;

impl log::Log for Log {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }
    fn log(&self, record: &log::Record<'_>) {
        if record.target().starts_with("deck_hotkeys") {
            eprintln!("[{}] {}", record.level(), record.args());
        }
    }
    fn flush(&self) {}
}

fn backend(name: &str) -> Result<BackendKind, Box<dyn Error>> {
    Ok(match name {
        "portal" => BackendKind::Portal,
        "x11" => BackendKind::X11,
        "windows-hotkey" => BackendKind::WindowsHotkey,
        "windows-hook" => BackendKind::WindowsHook,
        "mac-hotkey" => BackendKind::MacHotkey,
        "mac-event-tap" => BackendKind::MacEventTap,
        _ => return Err(format!("unknown backend {name:?}").into()),
    })
}

fn main() -> Result<(), Box<dyn Error>> {
    log::set_logger(&Log).map_err(|error| error.to_string())?;
    log::set_max_level(log::LevelFilter::Debug);

    // The hotkeys of macOS arrive through the event loop of the main thread. An app has one; here
    // the rest runs on another thread.
    #[cfg(target_os = "macos")]
    {
        #[link(name = "Carbon", kind = "framework")]
        unsafe extern "C" {
            fn RunApplicationEventLoop();
        }
        std::thread::spawn(|| {
            let code = match run() {
                Ok(()) => 0,
                Err(error) => {
                    eprintln!("{error}");
                    1
                }
            };
            std::process::exit(code);
        });
        // SAFETY: takes nothing, and this is the main thread.
        unsafe { RunApplicationEventLoop() };
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    run()
}

fn run() -> Result<(), Box<dyn Error>> {
    let mut config = HotkeyConfig::new("dev.rizzydeck.HotkeysExample", "Hotkeys Example");
    let mut shortcuts = Vec::new();
    let (mut capture, mut raw, mut settings, mut forget) = (false, false, false, false);
    let mut more = false;
    let mut deadline = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--backend" => config.backends.push(backend(&value()?)?),
            "--app-id" => config.app_id = value()?,
            "--state-dir" => config.state_dir = Some(value()?.into()),
            "--seconds" => {
                deadline = Instant::now().checked_add(Duration::from_secs(value()?.parse()?));
            }
            "--desktop-entry" => {
                config.desktop_entry = Some(DesktopEntry {
                    program: std::env::current_exe()?,
                    icon: "input-keyboard".to_owned(),
                    hidden: true,
                });
            }
            "--more" => more = true,
            "--capture" => capture = true,
            "--raw" => raw = true,
            "--settings" => settings = true,
            "--forget" => forget = true,
            _ => {
                let (id, keys) = arg.split_once('=').ok_or(format!("what is {arg:?}?"))?;
                shortcuts.push((id.to_owned(), keys.parse()?));
            }
        }
    }
    if shortcuts.is_empty() {
        shortcuts.push(("one".to_owned(), "Meta+Ctrl+F9".parse()?));
        shortcuts.push(("two".to_owned(), "Meta+Ctrl+F10".parse()?));
    }

    let manager = HotkeyManager::new(config);
    let events = manager.events();
    let changes = manager.status_changes();
    if capture {
        println!("Press the new shortcut, or Esc...");
        let options = CaptureOptions {
            exclusive: true,
            ..CaptureOptions::new(Duration::from_secs(10))
        };
        match manager.capture_with(options, |held| println!("  held: {held}")) {
            Ok(shortcut) => shortcuts.push(("recorded".to_owned(), shortcut)),
            Err(error) => println!("Nothing recorded: {error}"),
        }
    }
    let wanted: Vec<_> = (shortcuts.iter().map(|(_, keys)| (*keys, more))).collect();
    let specs = shortcuts.iter().zip(share_out(&wanted));
    let specs = specs.map(|((id, shortcut), also)| {
        HotkeySpec::new(id, *shortcut, format!("Example {id}")).with_also(also)
    });
    for (spec, error) in manager.replace_all(specs) {
        println!("{}: {error}", spec.id);
    }
    if !manager.wait_settled(Duration::from_secs(10)) {
        println!("Some shortcuts are still starting.");
    }
    print_status(&manager.status());
    changes.drain();
    if settings {
        println!("settings: {:?}", manager.open_desktop_settings());
    }

    let raw = raw.then(|| manager.raw_events()).transpose()?;
    let started = Instant::now();
    let stamp = |at: Instant| at.saturating_duration_since(started).as_secs_f64();
    println!("Listening.");
    while deadline.is_none_or(|deadline| Instant::now() < deadline) {
        if let Ok(event) = events.recv_timeout(Duration::from_millis(20)) {
            println!("{:8.3} {} {:?}", stamp(event.at), event.id, event.state);
        }
        for event in raw.iter().flat_map(|raw| raw.try_iter()) {
            println!(
                "{:8.3} raw {} {:?}",
                stamp(event.at),
                event.input,
                event.state
            );
        }
        for change in changes.try_iter() {
            println!(
                "changed: {} {:?} {:?} {}",
                change.id,
                change.state,
                names(&change.keys),
                change.reason
            );
        }
    }
    if forget {
        for (id, _) in &shortcuts {
            manager.unregister(id);
        }
        // The desktop is told a moment later.
        std::thread::sleep(Duration::from_secs(1));
    }
    drop(manager);
    for event in events.try_iter() {
        println!(
            "{:8.3} {} {:?} (at the end)",
            stamp(event.at),
            event.id,
            event.state
        );
    }
    Ok(())
}

fn names(keys: &[Shortcut]) -> Vec<String> {
    keys.iter().map(Shortcut::to_string).collect()
}

fn print_status(status: &HotkeyStatus) {
    for backend in &status.backends {
        let mark = if backend.available { "ok" } else { "--" };
        println!("[{mark}] {}: {}", backend.backend, backend.message);
    }
    if let Some(problem) = &status.capture_problem {
        println!("Recording is not possible: {problem}");
    }
    for binding in &status.bindings {
        println!(
            "{} = {}: {:?} by {:?}, effective {:?} ({:?}), consumed: {}\n    {}",
            binding.id,
            binding.shortcut,
            binding.state,
            binding.backend,
            names(&binding.keys),
            binding.effective_text,
            binding.consumed,
            binding.reason
        );
        for (keys, why) in &binding.missing {
            println!("    not as {keys}: {why}");
        }
    }
}
