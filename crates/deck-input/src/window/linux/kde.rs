//! KDE Plasma. Wayland clients cannot see each other's windows, but KWin runs scripts that can. The
//! script in `kwin.js` is loaded over D-Bus, listens to KWin's signals, and calls back over D-Bus.

use super::with_process;
use crate::display::Point;
use crate::error::{InputError, Result};
use crate::window::{ActiveScreen, FocusedWindow, Publisher, WindowEvents, WindowWatcher, events};
use parking_lot::{Condvar, Mutex};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use zbus::blocking::{Connection, MessageIterator, connection};

const SERVICE: &str = "KWin";
const KWIN: &str = "org.kde.KWin";
const SCRIPTING: &str = "org.kde.kwin.Scripting";
const OBJECT: &str = "/org/rizzydeck/WindowWatcher";
const INTERFACE: &str = "org.rizzydeck.WindowWatcher";
const SCRIPT: &str = include_str!("kwin.js");
const SCRIPT_PREFIX: &str = "rizzy-deck-window-watcher-";

/// Where the pointer is, for [`ask`].
const POINTER: &str = "({ x: workspace.cursorPos.x, y: workspace.cursorPos.y })";
/// The windows that a taskbar shows, for [`ask`]. Plasma 6 has the first name, Plasma 5 the second.
const WINDOWS: &str = "(workspace.windowList ? workspace.windowList() : workspace.clientList())
    .filter(function (w) { return w.normalWindow && !w.skipTaskbar; })
    .map(function (w) {
        return {
            app_id: String(w.resourceClass || w.desktopFileName || w.resourceName || \"\"),
            title: String(w.caption || \"\"),
            pid: Number(w.pid || 0),
            id: String(w.internalId || \"\")
        };
    })";

/// How many scripts to load at most to get past the numbers of others.
const MAX_SPARES: usize = 32;

/// How long to wait before each further try to load the script after KWin has started again.
const AGAIN: [Duration; 4] = [
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
];

/// How long KWin gets to load the script and report for the first time.
const FIRST_REPORT: Duration = Duration::from_secs(3);

fn error(error: zbus::Error) -> InputError {
    InputError::service(SERVICE, error)
}

/// Watches the focused window of KWin.
pub struct KdeWatcher(Arc<Inner>);

struct Inner {
    connection: Connection,
    shared: Arc<Shared>,
    script: Script,
}

/// What the script reported.
#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    reported: Condvar,
}

#[derive(Default)]
struct State {
    /// `None` until the first report.
    window: Option<Option<FocusedWindow>>,
    /// `None` until the script has told it.
    screen: Option<ActiveScreen>,
    listeners: Vec<Publisher>,
    /// KWin will not report any more.
    has_ended: bool,
}

impl Shared {
    fn report(&self, window: Option<FocusedWindow>) {
        let mut state = self.state.lock();
        state.window = Some(window.clone());
        state
            .listeners
            .retain_mut(|listener| listener.publish(window.clone()));
        self.reported.notify_all();
    }

    /// Nothing will be reported any more. The streams end, so that nobody takes the last window for the
    /// one that has the keyboard now.
    fn end(&self) {
        let mut state = self.state.lock();
        state.window = Some(None);
        state.screen = None;
        state.has_ended = true;
        state.listeners.clear();
        self.reported.notify_all();
    }

    /// KWin has gone, or another one is there, which does not know the script. `load` loads it, with a
    /// new try after each of these pauses. False if nothing will come any more.
    fn owner_changed(
        &self,
        owner: &str,
        pauses: &[Duration],
        load: impl Fn() -> zbus::Result<()>,
    ) -> bool {
        // Until the script reports, nobody knows which window has the keyboard.
        self.report(None);
        self.state.lock().screen = None;
        if owner.is_empty() {
            return true;
        }
        log::info!("KWin restarted, loading the window script again");
        let mut pauses = pauses.iter();
        while let Err(error) = load() {
            log::warn!("could not load the window script again: {error}");
            let Some(pause) = pauses.next() else {
                self.end();
                return false;
            };
            std::thread::sleep(*pause);
        }
        true
    }

    fn check(&self) -> Result<()> {
        if self.state.lock().has_ended {
            return Err(InputError::service(
                SERVICE,
                "it has stopped telling which window has the keyboard",
            ));
        }
        Ok(())
    }
}

/// The D-Bus object that the script calls.
struct Receiver(Arc<Shared>);

#[zbus::interface(name = "org.rizzydeck.WindowWatcher")]
impl Receiver {
    /// Everything is a string, because KWin guesses the D-Bus types of numbers.
    fn focused(
        &self,
        exists: String,
        app_id: String,
        title: String,
        pid: String,
        id: String,
        fullscreen: String,
    ) {
        let window = (!exists.is_empty()).then(|| FocusedWindow {
            id: Some(id).filter(|id| !id.is_empty()),
            fullscreen: match &*fullscreen {
                "1" => Some(true),
                "0" => Some(false),
                _ => None,
            },
            ..with_process(app_id, title, pid.parse().ok())
        });
        self.0.report(window);
    }

    /// "0,0,2560,1440,DP-1"
    fn screen(&self, screen: String) {
        let screen = parse_screen(&screen);
        if screen.is_none() {
            log::debug!("KWin told of a screen in an unknown way");
        }
        self.0.state.lock().screen = screen;
    }
}

fn parse_screen(text: &str) -> Option<ActiveScreen> {
    let mut parts = text.splitn(5, ',');
    let mut number = || -> Option<f64> {
        let number: f64 = parts.next()?.parse().ok()?;
        number.is_finite().then_some(number)
    };
    let area = (number()?, number()?, number()?, number()?);
    let name = parts.next()?.to_owned();
    Some(ActiveScreen { name, area })
}

/// The D-Bus object that a script of [`ask`] calls.
struct Answers(flume::Sender<String>);

#[zbus::interface(name = "org.rizzydeck.WindowWatcher")]
impl Answers {
    fn answer(&self, json: String) {
        // Nobody waits any more for one that comes too late.
        let _ = self.0.try_send(json);
    }
}

/// Lets KWin evaluate an expression of its scripting language, once.
fn ask<T: DeserializeOwned>(expression: &str) -> Result<T> {
    let (sender, answers) = flume::bounded(1);
    let connection = connection::Builder::session()
        .and_then(|builder| {
            builder
                .method_timeout(Duration::from_secs(5))
                .serve_at(OBJECT, Answers(sender))?
                .build()
        })
        .map_err(error)?;
    let service = connection
        .unique_name()
        .ok_or_else(|| InputError::service(SERVICE, "the D-Bus session gave no name"))?
        .to_string();
    let text = format!(
        "callDBus({service:?}, {OBJECT:?}, {INTERFACE:?}, \"Answer\", JSON.stringify({expression}));"
    );
    let script = Script::write_text(&directory(), &text)
        .map_err(|error| InputError::os("writing the KWin script", error))?;
    let answer = script.load(&connection).map_err(error).and_then(|()| {
        answers
            .recv_timeout(FIRST_REPORT)
            .map_err(|_| InputError::service(SERVICE, "the script did not answer"))
    });
    if let Err(error) = script.unload(&connection) {
        log::debug!("could not unload the KWin script: {error}");
    }
    let _ = std::fs::remove_file(&script.path);
    serde_json::from_str(&answer?).map_err(|error| InputError::service(SERVICE, error))
}

/// Where the pointer is.
pub(crate) fn pointer() -> Result<Point> {
    ask(POINTER)
}

/// Where the script files go while KWin has them.
fn directory() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map_or_else(std::env::temp_dir, PathBuf::from)
        .join("rizzy-deck")
}

/// The script file, and the name of the script in KWin.
struct Script {
    name: String,
    path: PathBuf,
}

impl Script {
    fn write(directory: &Path, service: &str) -> std::io::Result<Self> {
        let text = SCRIPT
            .replace("SERVICE", &format!("{service:?}"))
            .replace("PATH", &format!("{OBJECT:?}"))
            .replace("INTERFACE", &format!("{INTERFACE:?}"));
        Self::write_text(directory, &text)
    }

    fn write_text(directory: &Path, text: &str) -> std::io::Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        std::fs::create_dir_all(directory)?;
        let name = format!(
            "{SCRIPT_PREFIX}{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let path = directory.join(format!("{name}.js"));
        std::fs::write(&path, text)?;
        Ok(Self { name, path })
    }

    /// Loads and starts the script.
    fn load(&self, connection: &Connection) -> zbus::Result<()> {
        let mut spares = Vec::new();
        let id = self.load_reachable(connection, &mut spares);
        for spare in spares {
            unload(connection, &spare)?;
        }
        let id = id?;
        // Plasma 6 has the first path, Plasma 5 the second.
        let run = |path: String| {
            connection.call_method(Some(KWIN), path, Some("org.kde.kwin.Script"), "run", &())
        };
        run(format!("/Scripting/Script{id}")).or_else(|_| run(format!("/{id}")))?;
        Ok(())
    }

    /// Loads the script and returns its number, under which it can be started.
    ///
    /// KWin numbers a script by how many there are. After another program has unloaded one that is
    /// not the last, the next number belongs to a script that is still there, and starting it would
    /// start that one. More scripts, which do nothing, then take up numbers until one is free.
    fn load_reachable(
        &self,
        connection: &Connection,
        spares: &mut Vec<String>,
    ) -> zbus::Result<i32> {
        for attempt in 0..MAX_SPARES {
            // KWin refuses a name it knows already.
            self.unload(connection)?;
            let taken = running_scripts(connection)?;
            let id = self.load_as(connection, &self.name)?;
            if id >= 0 && !taken.contains(&id) {
                return Ok(id);
            }
            log::debug!("KWin gave the script the number {id}, which is taken");
            self.unload(connection)?;
            let spare = format!("{}-spare{attempt}", self.name);
            self.load_as(connection, &spare)?;
            spares.push(spare);
        }
        Err(zbus::Error::Failure("it did not load the script".into()))
    }

    fn load_as(&self, connection: &Connection, name: &str) -> zbus::Result<i32> {
        connection
            .call_method(
                Some(KWIN),
                "/Scripting",
                Some(SCRIPTING),
                "loadScript",
                &(self.path.to_string_lossy(), name),
            )?
            .body()
            .deserialize()
    }

    fn unload(&self, connection: &Connection) -> zbus::Result<()> {
        unload(connection, &self.name)
    }
}

/// The numbers of the scripts that KWin has. None on Plasma 5, which keeps them elsewhere.
fn running_scripts(connection: &Connection) -> zbus::Result<Vec<i32>> {
    let reply = connection.call_method(
        Some(KWIN),
        "/Scripting",
        Some("org.freedesktop.DBus.Introspectable"),
        "Introspect",
        &(),
    )?;
    Ok(script_numbers(reply.body().deserialize()?))
}

fn script_numbers(introspection: &str) -> Vec<i32> {
    introspection
        .split("<node name=\"Script")
        .skip(1)
        .filter_map(|rest| rest.split_once('"')?.0.parse().ok())
        .collect()
}

fn unload(connection: &Connection, name: &str) -> zbus::Result<()> {
    connection
        .call_method(
            Some(KWIN),
            "/Scripting",
            Some(SCRIPTING),
            "unloadScript",
            &(name,),
        )
        .map(drop)
}

/// The process that wrote a script file, if it is one of ours.
fn script_owner(file_name: &str) -> Option<u32> {
    let rest = file_name.strip_prefix(SCRIPT_PREFIX)?.strip_suffix(".js")?;
    rest.split_once('-')?.0.parse().ok()
}

/// Removes scripts of processes that ended without cleaning up.
fn remove_stale(connection: &Connection, directory: &Path) {
    let Ok(files) = std::fs::read_dir(directory) else {
        return;
    };
    for file in files.flatten() {
        let name = file.file_name().to_string_lossy().into_owned();
        let Some(owner) = script_owner(&name) else {
            continue;
        };
        if !Path::new(&format!("/proc/{owner}")).exists() {
            log::debug!("removing the KWin script {name} of an ended process");
            let _ = unload(connection, name.trim_end_matches(".js"));
            let _ = std::fs::remove_file(file.path());
        }
    }
}

impl KdeWatcher {
    /// Loads the script into KWin and waits for its first report.
    pub fn open() -> Result<Self> {
        let shared = Arc::new(Shared::default());
        let connection = connection::Builder::session()
            .and_then(|builder| {
                builder
                    .method_timeout(Duration::from_secs(5))
                    .serve_at(OBJECT, Receiver(shared.clone()))?
                    .build()
            })
            .map_err(error)?;
        let service = connection
            .unique_name()
            .ok_or_else(|| InputError::service(SERVICE, "the D-Bus session gave no name"))?
            .to_string();
        let directory = directory();
        remove_stale(&connection, &directory);
        let script = Script::write(&directory, &service)
            .map_err(|error| InputError::os("writing the KWin script", error))?;
        // From here on, dropping `watcher` cleans up.
        let watcher = Self(Arc::new(Inner {
            connection,
            shared,
            script,
        }));
        watcher
            .0
            .script
            .load(&watcher.0.connection)
            .map_err(|e| match e {
                zbus::Error::MethodError(ref name, ..)
                    if name.as_str().ends_with("ServiceUnknown") =>
                {
                    InputError::unsupported(
                        "finding the focused window on KDE Plasma",
                        "KWin is not running in this session",
                    )
                }
                e => error(e),
            })?;
        watcher.0.reload_after_restarts()?;

        let mut state = watcher.0.shared.state.lock();
        if state.window.is_none() {
            let timeout = watcher.0.shared.reported.wait_for(&mut state, FIRST_REPORT);
            if timeout.timed_out() && state.window.is_none() {
                return Err(InputError::service(
                    SERVICE,
                    "the script was loaded but did not report; \
                     see: journalctl --user -b | grep kwin",
                ));
            }
        }
        drop(state);
        Ok(watcher)
    }
}

impl Inner {
    /// KWin forgets the script when it restarts. This loads it again.
    fn reload_after_restarts(&self) -> Result<()> {
        let rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .sender("org.freedesktop.DBus")
            .and_then(|rule| rule.interface("org.freedesktop.DBus"))
            .and_then(|rule| rule.member("NameOwnerChanged"))
            .and_then(|rule| rule.arg(0, KWIN))
            .map_err(error)?
            .build();
        let connection = self.connection.clone();
        let changes = MessageIterator::for_match_rule(rule, &connection, None).map_err(error)?;
        let script = Script {
            name: self.script.name.clone(),
            path: self.script.path.clone(),
        };
        let shared = self.shared.clone();
        std::thread::Builder::new()
            .name("deck-kwin-restarts".into())
            .spawn(move || {
                // Ends when `Inner::drop` closes the connection.
                for change in changes {
                    let Ok(change) = change else { break };
                    let Ok((_, _, owner)) = change.body().deserialize::<(String, String, String)>()
                    else {
                        continue;
                    };
                    if !shared.owner_changed(&owner, &AGAIN, || script.load(&connection)) {
                        return;
                    }
                }
                shared.end();
            })
            .map_err(|error| InputError::os("starting a thread for KWin", error))?;
        Ok(())
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Err(error) = self.script.unload(&self.connection) {
            log::debug!("could not unload the KWin script: {error}");
        }
        let _ = std::fs::remove_file(&self.script.path);
        let _ = self.connection.clone().close();
    }
}

impl WindowWatcher for KdeWatcher {
    fn backend(&self) -> &'static str {
        "kwin"
    }

    fn current(&self) -> Result<Option<FocusedWindow>> {
        self.0.shared.check()?;
        Ok(self.0.shared.state.lock().window.clone().flatten())
    }

    fn active_screen(&self) -> Result<ActiveScreen> {
        self.0.shared.check()?;
        let screen = self.0.shared.state.lock().screen.clone();
        screen.ok_or_else(|| {
            InputError::unsupported(
                "finding the active screen on KDE Plasma",
                "this version of KWin has not told it; Plasma 6 does",
            )
        })
    }

    fn watch(&self) -> Result<WindowEvents> {
        // The stream keeps the script alive, even after the watcher is dropped.
        let inner = self.0.clone();
        let (mut publisher, events) = events(move || drop(inner));
        self.0.shared.check()?;
        let mut state = self.0.shared.state.lock();
        publisher.publish(state.window.clone().flatten());
        state.listeners.push(publisher);
        Ok(events)
    }

    fn windows(&self) -> Result<Vec<FocusedWindow>> {
        #[derive(Deserialize)]
        struct Window {
            app_id: String,
            title: String,
            pid: u32,
            id: String,
        }
        let windows: Vec<Window> = ask(WINDOWS)?;
        Ok(windows
            .into_iter()
            .map(|window| FocusedWindow {
                id: Some(window.id).filter(|id| !id.is_empty()),
                ..with_process(window.app_id, window.title, Some(window.pid))
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_gets_its_addresses() {
        let directory = tempfile::tempdir().unwrap();
        let script = Script::write(directory.path(), ":1.42").unwrap();
        let text = std::fs::read_to_string(&script.path).unwrap();
        assert!(
            text.contains(
                r#"callDBus(":1.42", "/org/rizzydeck/WindowWatcher", "org.rizzydeck.WindowWatcher", "Focused""#
            ),
            "{text}"
        );
        let file = script.path.file_name().unwrap().to_str().unwrap();
        assert_eq!(script_owner(file), Some(std::process::id()));
        assert_eq!(script_owner("other.js"), None);
        assert_eq!(script_owner("rizzy-deck-window-watcher-x-1.js"), None);
    }

    #[test]
    fn windows_of_one_process_differ() {
        let shared = Arc::new(Shared::default());
        let receiver = Receiver(shared.clone());
        let report = |id: &str, fullscreen: &str| {
            let [exists, app, title, pid] = ["1", "app", "T", "1"].map(String::from);
            receiver.focused(exists, app, title, pid, id.into(), fullscreen.into());
            shared.state.lock().window.clone().flatten().unwrap()
        };
        let focused = |id: &str| {
            let window = report(id, "0");
            (window.id.clone(), window.key().unwrap())
        };
        let (id, one) = focused("{1}");
        assert_eq!(id.as_deref(), Some("{1}"));
        assert!(focused("{2}").1 != one && focused("{1}").1 == one);
        assert_eq!(focused("").0, None);
        let told = ["1", "0", ""].map(|told| report("{1}", told).fullscreen);
        assert_eq!(told, [Some(true), Some(false), None]);
    }

    #[test]
    fn the_active_screen_is_kept_until_kwin_goes() {
        let shared = Arc::new(Shared::default());
        let receiver = Receiver(shared.clone());
        let known = || shared.state.lock().screen.clone();
        assert_eq!(known(), None);
        receiver.screen("-1280,0,1280,720.5,DP-4, left".into());
        let screen = ActiveScreen {
            name: "DP-4, left".into(),
            area: (-1280.0, 0.0, 1280.0, 720.5),
        };
        assert_eq!(known(), Some(screen));
        receiver.screen("undefined,0,1,1,DP-1".into());
        assert_eq!(known(), None);
        receiver.screen("0,0,800,600,DP-1".into());
        assert!(known().is_some());
        assert!(shared.owner_changed("", &[], || Ok(())));
        assert_eq!(known(), None, "another KWin has to tell it anew");
    }

    /// `DECK_TEST_KWIN="--output-count 2" tests/nested.sh cargo test -p deck-input --lib -- --ignored active_screen`
    #[test]
    #[ignore = "needs the KWin of tests/nested.sh with two outputs, and changes its active screen"]
    fn the_active_screen_follows_the_user() {
        if std::env::var_os("DECK_NESTED").is_none() {
            panic!("not in the session of the user: run it through tests/nested.sh");
        }
        let watcher = KdeWatcher::open().unwrap();
        // Told before the first window is, so there is nothing to wait for.
        let first = watcher.active_screen().unwrap();
        let mut seen = vec![first.clone()];
        for _ in 0..2 {
            let before = watcher.active_screen().unwrap();
            // In KWin itself. No input is made.
            let _: u32 =
                ask("(workspace.slotSwitchToNextScreen(), workspace.cursorPosChanged(), 1)")
                    .unwrap();
            let started = std::time::Instant::now();
            while watcher.active_screen().unwrap() == before {
                assert!(
                    started.elapsed() < Duration::from_secs(5),
                    "still {before:?}"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            println!("known after {:?}", started.elapsed());
            seen.push(watcher.active_screen().unwrap());
        }
        println!("{seen:?}");
        assert_ne!(seen[0], seen[1]);
        assert_eq!(seen[0], seen[2]);
    }

    #[test]
    fn the_numbers_of_other_scripts_are_known() {
        let text = r#"<node>
            <interface name="org.kde.kwin.Scripting"/>
            <node name="Script1"/>
            <node name="Script12"/>
            <node name="Scripture"/>
        </node>"#;
        assert_eq!(script_numbers(text), [1, 12]);
    }

    #[test]
    fn reports_reach_everyone() {
        let shared = Shared::default();
        let (publisher, events) = events(|| {});
        shared.state.lock().listeners.push(publisher);
        let window = with_process("app".into(), "one".into(), None);
        shared.report(Some(window.clone()));
        shared.report(Some(window.clone()));
        shared.report(None);
        assert_eq!(events.try_recv(), Ok(Some(window)));
        assert_eq!(events.try_recv(), Ok(None));
        drop(events);
        shared.report(None);
        assert!(shared.state.lock().listeners.is_empty());
        assert_eq!(shared.state.lock().window, Some(None));
    }

    #[test]
    fn without_kwin_no_window_has_the_keyboard() {
        let shared = Shared::default();
        let listen = || {
            let (publisher, events) = events(|| {});
            shared.state.lock().listeners.push(publisher);
            events
        };
        let events = listen();
        let window = with_process("app".into(), "one".into(), None);
        shared.report(Some(window.clone()));
        assert_eq!(events.try_recv(), Ok(Some(window.clone())));
        assert!(shared.owner_changed("", &[], || unreachable!("there is nobody to load it")));
        assert_eq!(events.try_recv(), Ok(None));
        assert!(shared.check().is_ok(), "it may come back");

        // The first try is too early.
        let tries = std::cell::Cell::new(0);
        let refused = || Err(zbus::Error::Failure("not yet".into()));
        let again = [Duration::ZERO; 2];
        assert!(shared.owner_changed(":1.7", &again, || {
            tries.set(tries.get() + 1);
            if tries.get() < 3 { refused() } else { Ok(()) }
        }));
        shared.report(Some(window.clone()));
        assert_eq!(events.try_recv(), Ok(Some(window)));

        // It never works again.
        assert!(!shared.owner_changed(":1.8", &again, refused));
        assert_eq!(events.recv(), Ok(None));
        assert!(events.recv().is_err(), "the stream has ended");
        assert!(shared.check().is_err());
    }

    #[test]
    #[ignore = "needs KDE Plasma"]
    fn kwin_reports_the_focused_window() {
        let watcher = KdeWatcher::open().unwrap();
        println!("{:?}", watcher.current().unwrap());
        let events = watcher.watch().unwrap();
        assert_eq!(events.recv().unwrap(), watcher.current().unwrap());
        let name = watcher.0.script.name.clone();
        let loaded = || -> bool {
            Connection::session()
                .unwrap()
                .call_method(
                    Some(KWIN),
                    "/Scripting",
                    Some(SCRIPTING),
                    "isScriptLoaded",
                    &(&name,),
                )
                .unwrap()
                .body()
                .deserialize()
                .unwrap()
        };
        drop(watcher);
        assert!(loaded(), "the stream keeps the script");
        drop(events);
        assert!(!loaded(), "nothing stays behind in KWin");
    }
}
