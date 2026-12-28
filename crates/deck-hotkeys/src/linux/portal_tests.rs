use super::*;
use crate::{BindingState, HotkeyEvent, HotkeySpec, HotkeyState, HotkeyStatus};
use deck_core::injected::Out;
use deck_core::shortcut::share_out;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use zbus::object_server::SignalEmitter;

fn keys(text: &str) -> Shortcut {
    text.parse().unwrap()
}

fn wanted(id: &str, shortcut: &str) -> Wanted {
    Wanted {
        id: id.into(),
        description: String::new(),
        trigger: keys(shortcut).to_portal_accelerator().unwrap(),
        shortcut: Some(keys(shortcut)),
    }
}

#[test]
fn only_changes_of_the_app_are_registered_anew() {
    let known = |trigger: &str| Registered {
        trigger: trigger.into(),
        description: String::new(),
        granted: true,
        asked: None,
        changing: Vec::new(),
    };
    let known = BTreeMap::from([
        ("same".into(), known("CTRL+F1")),
        ("changed by app".into(), known("CTRL+F1")),
        ("changed by user".into(), known("CTRL+F1")),
        ("removed by user".into(), known("CTRL+F1")),
        ("app follows user".into(), known("CTRL+F1")),
    ]);
    let current = [
        ("same", "Ctrl+F1"),
        ("changed by app", "Ctrl+F1"),
        ("changed by user", "Ctrl+F5"),
        ("removed by user", ""),
        ("app follows user", "Ctrl+F2"),
        ("unknown with keys", "Ctrl+F7"),
        ("interrupted question", ""),
    ];
    let current = current.map(|(id, keys)| (id.to_owned(), keys.to_owned()));
    let wanted = [
        wanted("same", "Ctrl+F1"),
        wanted("changed by app", "Ctrl+F2"),
        wanted("changed by user", "Ctrl+F1"),
        wanted("removed by user", "Ctrl+F1"),
        wanted("app follows user", "Ctrl+F2"),
        wanted("unknown with keys", "Ctrl+F1"),
        wanted("interrupted question", "Ctrl+F1"),
        wanted("new", "Ctrl+F1"),
    ];
    let outdated = outdated(&wanted, &known, &current.into(), |text| text.parse().ok());
    assert_eq!(outdated, ["changed by app", "interrupted question"]);
}

#[test]
fn a_missing_portal_is_looked_for_without_end() {
    let seconds =
        |failures, was_refused| retry_after(failures, was_refused).map(|delay| delay.as_secs());
    let first: Vec<_> = (0..7).map(|failures| seconds(failures, false)).collect();
    assert_eq!(first, [2, 4, 8, 16, 32, 64, 64].map(Some));
    assert_eq!(seconds(u32::MAX, false), Some(64));
    // A desktop that says no is not asked for ever.
    assert_eq!(seconds(7, true), Some(64));
    assert_eq!(seconds(8, true), None);
}

#[test]
fn renamed_bindings_keep_the_id_that_the_desktop_knows() {
    let mut known = Known::default();
    let id = |known: &Known, id: &str| known.desktop_id(id.to_owned());
    let (old, new) = ("command:soundpad.stop_all", "command:soundboard.stop_all");
    assert_eq!(id(&known, new), new, "a new installation");
    let registered = Registered {
        trigger: "CTRL+F1".into(),
        description: String::new(),
        granted: true,
        asked: None,
        changing: Vec::new(),
    };
    known.list.insert(old.into(), registered.clone());
    assert_eq!(id(&known, new), old);
    assert_eq!(
        id(&known, "soundboard:sound.1"),
        "soundboard:sound.1",
        "added since"
    );
    assert_eq!(id(&known, "command:a.b"), "command:a.b");
    known.list.insert(new.into(), registered);
    assert_eq!(id(&known, new), new);
}

#[test]
fn desktop_entries_stay_on_their_lines() {
    let entry = crate::DesktopEntry {
        program: "/opt/deck app\nExec=evil".into(),
        icon: "deck".into(),
        hidden: true,
    };
    assert_eq!(
        entry_text("Rizzy", &entry),
        "[Desktop Entry]\nType=Application\nName=Rizzy\nExec=\"/opt/deck app\\nExec=evil\"\nIcon=deck\n\
         NoDisplay=true\n"
    );
}

#[test]
fn a_path_with_spaces_is_one_word_for_the_desktop() {
    let exec = |program: &str| {
        let entry = crate::DesktopEntry {
            program: program.into(),
            icon: "deck".into(),
            hidden: false,
        };
        let text = entry_text("Rizzy", &entry);
        let line = text.lines().find_map(|line| line.strip_prefix("Exec="));
        line.unwrap().to_owned()
    };
    assert_eq!(exec("/usr/bin/rizzy-deck"), r#""/usr/bin/rizzy-deck""#);
    assert_eq!(exec("/my builds/rizzy-deck"), r#""/my builds/rizzy-deck""#);
    // The string type of the entry takes one of the two backslashes away.
    assert_eq!(exec(r#"/a"b/$c"#), r#""/a\\"b/\\$c""#);
    // GLib would refuse an entry that has a percent sign in its first word.
    assert_eq!(exec("/100%/deck"), r#"nice -n 0 "/100%%/deck""#);
}

#[test]
fn only_an_entry_of_its_own_is_corrected() {
    let dir = tempfile::tempdir().unwrap();
    let (home, system) = (dir.path().join("home"), dir.path().join("system"));
    let text = |program: &str| {
        let config = entry_config(program);
        entry_text(&config.app_name, &config.desktop_entry.unwrap())
    };
    let install = |program: &str| {
        let places = [system.clone()];
        install_entry_in(&home, &places, &entry_config(program)).unwrap()
    };
    let file = format!("applications/{APP}.desktop");
    let path = home.join(&file);
    let installed = || std::fs::read_to_string(&path).unwrap();

    assert!(install("/tmp/.mount_a/deck"));
    assert!(!install("/tmp/.mount_a/deck"), "nothing to do");
    assert!(install("/home/me/deck.AppImage"));
    assert_eq!(installed(), text("/home/me/deck.AppImage"));
    // Earlier versions did not quote the program.
    let old = text("/x").replace("\"/x\"", "/tmp/.mount_b/deck");
    std::fs::write(&path, old).unwrap();
    assert!(install("/home/me/deck.AppImage"));
    assert_eq!(installed(), text("/home/me/deck.AppImage"));

    let changed = text("/gone").replace("Name=Test", "Name=Mine");
    std::fs::write(&path, &changed).unwrap();
    assert!(!install("/home/me/deck.AppImage"));
    assert_eq!(installed(), changed);

    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir_all(system.join("applications")).unwrap();
    std::fs::write(system.join(&file), "").unwrap();
    assert!(!install("/home/me/deck.AppImage"));
    assert!(!path.exists());
}

const APP: &str = "dev.rizzy.deck.test";
const ON_KDE: KeyEffect = KeyEffect {
    reaches_app: true,
    ends_hold: true,
};
const REQUEST: &str = "/org/freedesktop/portal/desktop/request/1/test";

/// A desktop that treats shortcuts as KDE does.
#[derive(Default)]
struct Desktop {
    app: String,
    sessions: u32,
    open: Option<String>,
    list: Keys,
    /// What the user was asked about.
    asked: Vec<Vec<String>>,
    /// Lets the question stand.
    hangs: bool,
    refuses: bool,
    /// Has no desktop entry for the app.
    unknown_app: bool,
    registrations: u32,
    /// What the shortcut service was asked to do and which keys were pressed, in order.
    calls: Vec<String>,
    /// The keys that each shortcut was registered with.
    defaults: Keys,
    /// The shortcuts that are switched off.
    away: BTreeSet<String>,
    /// How long the service takes to switch one off.
    delay: Duration,
    /// The service knows the shortcuts by other names.
    is_strange: bool,
    /// The service gives nothing back.
    loses_keys: bool,
    /// Words the keys in the user's language.
    is_foreign: bool,
    /// This key has a word of its own as well.
    other_word: Option<&'static str>,
    /// How long the service takes to tell the keys of a shortcut.
    slow_answers: Duration,
    /// How long it takes to change them.
    slow_changes: Duration,
    /// The service does not take a new default.
    refuses_defaults: bool,
    /// The keys that another program has.
    taken: Vec<String>,
    /// The new shortcuts whose keys another one had: the desktop asks about these in another way.
    conflicts: Vec<String>,
}

impl Desktop {
    /// Whether nothing has these keys.
    fn is_free(&self, keys: &str) -> bool {
        let mut used = self.list.values().flat_map(|keys| keys.split(", "));
        !used.any(|used| used == keys) && !self.taken.iter().any(|taken| taken == keys)
    }

    /// How the desktop calls these keys to the user.
    fn wording(&self, keys: &str) -> String {
        if self.is_foreign {
            let keys = keys.replace("F13", "Werkzeuge");
            match self.other_word {
                Some(key) => keys.replace(key, "Start 5"),
                None => keys,
            }
        } else {
            keys.to_owned()
        }
    }
}

/// The keys that a program asked for. Most layouts have other names for F13 to F23, and a test may run
/// with one of them.
fn understood(trigger: &str) -> Shortcut {
    let key = trigger.rfind('+').map_or(0, |plus| plus + 1);
    let (held, name) = trigger.split_at(key);
    let held = Shortcut::from_portal_accelerator(&format!("{held}F1")).unwrap();
    Shortcut::new(held.modifiers, Key::from_linux_keysym_name(name).unwrap())
}

/// The bits of Qt.
const BITS: [(Modifiers, i32); 4] = [
    (Modifiers::SHIFT, 0x0200_0000),
    (Modifiers::CTRL, 0x0400_0000),
    (Modifiers::ALT, 0x0800_0000),
    (Modifiers::META, 0x1000_0000),
];
/// Where the numbers of the keys begin.
const KEYS: i32 = 0x0100_0000;

/// Numbers that stand for some keys, as those of Qt do.
fn raw(keys: &str) -> Vec<(Vec<i32>,)> {
    let code = |keys: &str| match keys.parse::<Shortcut>() {
        Ok(shortcut) => {
            let bits = BITS.iter();
            let bits = bits.filter(|(one, _)| shortcut.modifiers.contains(*one));
            let key = KEYS + i32::from(shortcut.key().unwrap().to_evdev());
            bits.fold(key, |code, (_, bit)| code | bit)
        }
        // A modifier alone.
        Err(_) => BITS[3].1,
    };
    let keys = keys.split(", ").filter(|keys| !keys.is_empty());
    keys.map(|keys| (vec![code(keys), 0, 0, 0],)).collect()
}

/// The keys that a number stands for.
fn unraw(key: &(Vec<i32>,)) -> String {
    let code = key.0[0];
    let held = BITS.iter().filter(|(_, bit)| code & bit != 0);
    let modifiers = held.fold(Modifiers::NONE, |all, (one, _)| all | *one);
    let all = BITS.iter().fold(0, |all, (_, bit)| all | bit);
    let key = u16::try_from((code & !all) - KEYS).unwrap();
    Shortcut::new(modifiers, Key::from_evdev(key).unwrap()).to_string()
}

fn unraw_all(keys: &[(Vec<i32>,)]) -> String {
    keys.iter().map(unraw).collect::<Vec<_>>().join(", ")
}
type Shared = Arc<Mutex<Desktop>>;

struct Registry(Shared);
#[zbus::interface(name = "org.freedesktop.host.portal.Registry")]
impl Registry {
    fn register(
        &self,
        app: String,
        _options: HashMap<String, OwnedValue>,
    ) -> zbus::fdo::Result<()> {
        let mut desktop = self.0.lock();
        desktop.registrations += 1;
        if desktop.unknown_app {
            let problem = format!("App info not found for '{app}'");
            return Err(zbus::fdo::Error::Failed(problem));
        }
        desktop.app = app;
        Ok(())
    }
}

struct Kde(Shared);
#[zbus::interface(name = "org.kde.KGlobalAccel")]
impl Kde {
    #[zbus(name = "unregister")]
    fn unregister(&self, app: String, id: String) -> bool {
        assert_eq!(app, APP);
        self.0.lock().list.remove(&id).is_some()
    }

    #[zbus(name = "shortcutKeys")]
    fn shortcut_keys(&self, id: Vec<String>) -> Vec<(Vec<i32>,)> {
        let delay = self.0.lock().slow_answers;
        std::thread::sleep(delay);
        let desktop = self.0.lock();
        assert_eq!((id.len(), id[0].as_str()), (4, APP));
        let keys = desktop.list.get(&id[1]).filter(|_| !desktop.is_strange);
        keys.map(|keys| raw(keys)).unwrap_or_default()
    }

    #[zbus(name = "defaultShortcutKeys")]
    fn default_shortcut_keys(&self, id: Vec<String>) -> Vec<(Vec<i32>,)> {
        let desktop = self.0.lock();
        (desktop.defaults.get(&id[1]))
            .map(|keys| raw(keys))
            .unwrap_or_default()
    }

    #[zbus(name = "globalShortcutAvailable")]
    fn global_shortcut_available(&self, key: (Vec<i32>,), app: String) -> bool {
        assert_eq!(app, APP);
        self.0.lock().is_free(&unraw(&key))
    }

    /// Takes the keys that nothing else has, and tells the portal.
    #[zbus(name = "setForeignShortcutKeys")]
    async fn set_foreign_shortcut_keys(
        &self,
        id: Vec<String>,
        keys: Vec<(Vec<i32>,)>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) {
        let delay = self.0.lock().slow_changes;
        std::thread::sleep(delay);
        let (session, list) = {
            let mut desktop = self.0.lock();
            assert!(desktop.list.contains_key(&id[1]), "{id:?}");
            desktop.list.insert(id[1].clone(), String::new());
            let keys = keys.iter().map(unraw).filter(|keys| desktop.is_free(keys));
            let keys = keys.collect::<Vec<_>>().join(", ");
            desktop.calls.push(format!("keys {}: {keys}", id[1]));
            desktop.list.insert(id[1].clone(), keys);
            (desktop.open.clone(), listed(&desktop))
        };
        if let Some(session) = session {
            let session = OwnedObjectPath::try_from(session).unwrap();
            let body = (session, list);
            let to = None::<&str>;
            let connection = emitter.connection();
            (connection.emit_signal(to, PATH, SHORTCUTS, "ShortcutsChanged", &body))
                .await
                .unwrap();
        }
    }

    #[zbus(name = "setInactive")]
    fn set_inactive(&self, id: Vec<String>) {
        let delay = self.0.lock().delay;
        std::thread::sleep(delay);
        let mut desktop = self.0.lock();
        desktop.calls.push(format!("off {}", id[1]));
        desktop.away.insert(id[1].clone());
    }

    #[zbus(name = "setShortcutKeys")]
    fn set_shortcut_keys(
        &self,
        id: Vec<String>,
        keys: Vec<(Vec<i32>,)>,
        flags: u32,
    ) -> zbus::fdo::Result<Vec<(Vec<i32>,)>> {
        let mut desktop = self.0.lock();
        if flags == 8 {
            if desktop.refuses_defaults {
                return Err(zbus::fdo::Error::Failed("not now".into()));
            }
            let default = unraw_all(&keys);
            desktop.calls.push(format!("default {}: {default}", id[1]));
            desktop.defaults.insert(id[1].clone(), default);
            return Ok(keys);
        }
        let known = desktop
            .list
            .get(&id[1])
            .map(|keys| raw(keys))
            .unwrap_or_default();
        let which = if keys == known {
            "its keys"
        } else {
            "other keys"
        };
        desktop
            .calls
            .push(format!("on {} with {which} and {flags}", id[1]));
        if desktop.loses_keys {
            return Ok(Vec::new());
        }
        desktop.away.remove(&id[1]);
        Ok(known)
    }
}

struct FakeSession(Shared);
#[zbus::interface(name = "org.freedesktop.portal.Session")]
impl FakeSession {
    fn close(&self) {
        self.0.lock().open = None;
    }
}

fn listed(desktop: &Desktop) -> Vec<(String, Options<'static>)> {
    (desktop.list.iter())
        .map(|(id, keys)| {
            let keys = desktop.wording(keys);
            let about = Options::from([("trigger_description", Value::from(keys))]);
            (id.clone(), about)
        })
        .collect()
}

struct GlobalShortcuts(Shared);
impl GlobalShortcuts {
    async fn answer(
        emitter: &SignalEmitter<'_>,
        code: u32,
        results: Options<'_>,
    ) -> OwnedObjectPath {
        let interface = "org.freedesktop.portal.Request";
        emitter
            .connection()
            .emit_signal(
                None::<&str>,
                REQUEST,
                interface,
                "Response",
                &(code, results),
            )
            .await
            .unwrap();
        OwnedObjectPath::try_from(REQUEST).unwrap()
    }
}

#[zbus::interface(name = "org.freedesktop.portal.GlobalShortcuts")]
impl GlobalShortcuts {
    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        1
    }

    async fn create_session(
        &self,
        _options: HashMap<String, OwnedValue>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> OwnedObjectPath {
        let path = {
            let mut desktop = self.0.lock();
            assert_eq!(desktop.app, APP);
            assert_eq!(desktop.open, None, "the last session is still open");
            desktop.sessions += 1;
            let path = format!("{PATH}/session/1/test{}", desktop.sessions);
            desktop.open = Some(path.clone());
            path
        };
        let session = FakeSession(Arc::clone(&self.0));
        let server = emitter.connection().object_server().clone();
        server.at(path.as_str(), session).await.unwrap();
        Self::answer(&emitter, 0, [("session_handle", Value::from(path))].into()).await
    }

    async fn list_shortcuts(
        &self,
        _session: OwnedObjectPath,
        _options: HashMap<String, OwnedValue>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> OwnedObjectPath {
        let list = listed(&self.0.lock());
        Self::answer(&emitter, 0, [("shortcuts", Value::from(list))].into()).await
    }

    async fn bind_shortcuts(
        &self,
        session: OwnedObjectPath,
        shortcuts: Listed,
        _parent: String,
        _options: HashMap<String, OwnedValue>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> OwnedObjectPath {
        let (list, hangs) = {
            let mut desktop = self.0.lock();
            assert_eq!(desktop.open.as_deref(), Some(session.as_str()));
            desktop
                .list
                .retain(|id, _| shortcuts.iter().any(|(known, _)| known == id));
            let mut new = Vec::new();
            for (id, mut about) in shortcuts {
                if !desktop.list.contains_key(&id) {
                    new.push(id.clone());
                    let trigger = about.remove("preferred_trigger").unwrap();
                    let trigger = String::try_from(trigger).unwrap();
                    let keys = understood(&trigger);
                    if !desktop.is_free(&keys.to_string()) {
                        desktop.conflicts.push(id.clone());
                    }
                    let refused = desktop.refuses || desktop.hangs;
                    let keys = if refused {
                        String::new()
                    } else {
                        keys.to_string()
                    };
                    desktop.defaults.insert(id.clone(), keys.clone());
                    desktop.list.insert(id, keys);
                }
            }
            if !new.is_empty() {
                desktop.asked.push(new);
            }
            // Binding switches everything on.
            desktop.away.clear();
            (listed(&desktop), std::mem::take(&mut desktop.hangs))
        };
        if hangs {
            return OwnedObjectPath::try_from(REQUEST).unwrap();
        }
        Self::answer(&emitter, 0, [("shortcuts", Value::from(list))].into()).await
    }
}

/// Without any services to start: the usual configuration would bring up the real portal.
const BUS: &str = r#"<busconfig>
  <type>session</type>
  <listen>unix:tmpdir=/tmp</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>"#;

struct Bus {
    daemon: Child,
    address: String,
    desktop: Shared,
    connection: Connection,
    dir: tempfile::TempDir,
}

impl Bus {
    fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("bus.conf");
        std::fs::write(&config, BUS).unwrap();
        let mut daemon = Command::new("dbus-daemon")
            .args(["--nofork", "--nopidfile", "--print-address=1"])
            .arg(format!("--config-file={}", config.display()))
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut address = String::new();
        let output = daemon.stdout.take().unwrap();
        BufReader::new(output).read_line(&mut address).unwrap();
        let address = address.trim().to_owned();
        let desktop = Shared::default();
        let connection = Self::serve(&address, &desktop);
        Self {
            daemon,
            address,
            desktop,
            connection,
            dir,
        }
    }

    fn serve(address: &str, desktop: &Shared) -> Connection {
        let share = || Arc::clone(desktop);
        (Builder::address(address).unwrap())
            .serve_at(PATH, Registry(share()))
            .and_then(|b| b.serve_at(PATH, GlobalShortcuts(share())))
            .and_then(|b| b.serve_at("/kglobalaccel", Kde(share())))
            .and_then(|b| b.name(DESTINATION))
            .and_then(|b| b.name("org.kde.kglobalaccel"))
            .and_then(Builder::build)
            .unwrap()
    }

    /// The app, from a start to its end.
    fn app(&self) -> App {
        self.app_on(false)
    }

    /// The app on GNOME, if `has_groups`.
    fn app_on(&self, has_groups: bool) -> App {
        let config = HotkeyConfig::new(APP, "Test").with_state_dir(self.dir.path());
        let clock = Arc::new(AtomicU32::new(50_000));
        let read = Arc::clone(&clock);
        let own = OwnInput::with_clock(move || read.load(Ordering::SeqCst));
        let hub = Arc::new(Hub::with_own_input(own));
        let address = Some(self.address.clone());
        let portal = Portal::on_bus(&hub, &config, address, has_groups);
        let orders = portal.orders.clone();
        hub.set_backends(vec![Box::new(portal)]);
        App {
            events: hub.events(),
            hub,
            orders,
            clock,
            desktop: Arc::clone(&self.desktop),
        }
    }

    /// How many connections there are, the desktop's own included.
    fn connections(&self) -> usize {
        let path = "/org/freedesktop/DBus";
        let reply = (self.connection).call_method(Some(DBUS), path, Some(DBUS), "ListNames", &());
        let names: Vec<String> = reply.unwrap().body().deserialize().unwrap();
        names.iter().filter(|name| name.starts_with(':')).count()
    }

    fn emit(&self, signal: &str, body: &(impl Serialize + DynamicType)) {
        (self.connection)
            .emit_signal(None::<&str>, PATH, SHORTCUTS, signal, body)
            .unwrap();
    }

    fn session(&self) -> OwnedObjectPath {
        self.desktop
            .lock()
            .open
            .clone()
            .unwrap()
            .try_into()
            .unwrap()
    }

    fn press(&self, id: &str, down: bool) {
        self.press_at(id, down, 0);
    }

    fn press_at(&self, id: &str, down: bool, time: u64) {
        let signal = if down { "Activated" } else { "Deactivated" };
        self.emit(signal, &(self.session(), id, time, Options::new()));
    }

    fn calls(&self) -> Vec<String> {
        std::mem::take(&mut self.desktop.lock().calls)
    }

    /// The user edits keys in the settings.
    fn edit(&self, id: &str, keys: &str) {
        let list = {
            let mut desktop = self.desktop.lock();
            desktop.list.insert(id.into(), keys.into());
            listed(&desktop)
        };
        self.emit("ShortcutsChanged", &(self.session(), list));
    }

    fn asked(&self) -> Vec<String> {
        let mut desktop = self.desktop.lock();
        let asked = std::mem::take(&mut desktop.asked);
        asked.into_iter().map(|ids| ids.join("+")).collect()
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

struct App {
    hub: Arc<Hub>,
    events: Receiver<HotkeyEvent>,
    /// Shared with the backend, its worker and every thread that reads a connection.
    orders: Sender<Message>,
    /// Milliseconds, as the system counts them.
    clock: Arc<AtomicU32>,
    desktop: Shared,
}

/// The deck's own keyboard. The desktop handles what it writes at once.
struct Deck<'a>(&'a App, Key, &'a dyn Fn());

impl Out<String> for Deck<'_> {
    fn write(&mut self, down: bool) -> Result<(), String> {
        self.write_exact(down)
    }
    fn has_exact(&mut self) -> bool {
        true
    }
    fn write_exact(&mut self, down: bool) -> Result<(), String> {
        let what = if down { "down" } else { "up" };
        self.0
            .desktop
            .lock()
            .calls
            .push(format!("{} {what}", self.1));
        (self.2)();
        Ok(())
    }
}

impl App {
    /// The deck taps a key.
    fn tap(&self, key: Key) {
        self.tap_with(key, &|| ());
    }

    fn tap_with(&self, key: Key, meanwhile: &dyn Fn()) {
        let own = self.hub.own_input();
        own.press(key, &mut Deck(self, key, meanwhile)).unwrap();
        own.release(key, &mut Deck(self, key, &|| ())).unwrap();
    }

    /// Whether nothing was triggered. The portal's answer to a question asked now comes later than
    /// what it said before.
    fn is_quiet(&self) -> bool {
        std::thread::sleep(Duration::from_millis(200));
        self.events.is_empty()
    }

    fn bind(&self, id: &str, shortcut: &str) {
        let spec = HotkeySpec::new(id, keys(shortcut), "Test");
        self.hub
            .update(false, |router, _| router.insert(spec, vec![KIND]))
            .unwrap();
    }

    /// Makes these all the bindings there are. The flag says which are to work with more modifiers.
    fn bind_all(&self, wanted: &[(&str, &str, bool)]) {
        let list: Vec<_> = (wanted.iter())
            .map(|(_, shortcut, more)| (keys(shortcut), *more))
            .collect();
        let shares = share_out(&list);
        let ids = wanted.iter().map(|(id, ..)| (*id).to_owned()).collect();
        self.hub
            .update(true, |router, _| {
                router.retain(&ids);
                for ((id, shortcut, _), also) in wanted.iter().zip(shares) {
                    let spec = HotkeySpec::new(*id, keys(shortcut), "Test").with_also(also);
                    router.insert(spec, vec![KIND]);
                }
            })
            .unwrap();
    }

    /// Waits until a binding works with this many combinations, and returns the others.
    fn has(&self, id: &str, count: usize) -> Vec<(String, String)> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let status = self.settle();
            let binding = status.binding(id).unwrap();
            if binding.state == BindingState::Active && binding.keys.len() == count {
                let missing = binding.missing.iter();
                return missing
                    .map(|(keys, why)| (keys.to_string(), why.clone()))
                    .collect();
            }
            assert!(Instant::now() < deadline, "{binding:#?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn unbind(&self, id: &str) {
        assert!(
            self.hub
                .update(false, |router, _| router.remove(id))
                .unwrap()
        );
    }

    fn settle(&self) -> HotkeyStatus {
        assert!(self.hub.wait_settled(Duration::from_secs(10)));
        let (bindings, backends, _) = self.hub.status();
        HotkeyStatus {
            bindings,
            backends,
            capture_problem: None,
        }
    }

    /// Waits until a binding is in this state with these keys.
    fn expect(&self, id: &str, state: BindingState, keys: Option<&str>) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let status = self.settle();
            let binding = status.binding(id).unwrap();
            let effective = binding.keys.first().map(ToString::to_string);
            if binding.state == state && effective.as_deref() == keys {
                return;
            }
            assert!(Instant::now() < deadline, "{binding:#?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn hears(&self, id: &str, state: HotkeyState) {
        let event = self.events.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!((event.id.as_str(), event.state), (id, state));
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.hub.close();
    }
}

fn wait_until(what: &str, done: impl Fn() -> bool) {
    for _ in 0..300 {
        if done() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("{what} did not happen");
}

#[test]
#[ignore = "starts a dbus-daemon"]
fn asks_once_and_remembers() {
    let bus = Bus::start();
    {
        let app = bus.app();
        app.bind("a", "Ctrl+F9");
        app.bind("b", "Ctrl+F10");
        app.expect("a", BindingState::Active, Some("Ctrl+F9"));
        assert_eq!(bus.asked(), ["a+b"], "one question for both");
        bus.press("a", true);
        bus.press("a", true);
        app.hears("a", HotkeyState::Pressed);
        bus.press("a", false);
        app.hears("a", HotkeyState::Released);
        bus.edit("b", "Meta+K");
        app.expect("b", BindingState::Active, Some("Meta+K"));
        bus.press("a", true);
        app.hears("a", HotkeyState::Pressed);
        app.hub.close();
        app.hears("a", HotkeyState::Released);
    }
    assert_eq!(bus.desktop.lock().open, None);

    // The next run registers only one at first: the other keeps the user's keys.
    let app = bus.app();
    app.bind("a", "Ctrl+F9");
    app.expect("a", BindingState::Active, Some("Ctrl+F9"));
    app.bind("b", "Ctrl+F10");
    app.expect("b", BindingState::Active, Some("Meta+K"));
    assert!(bus.asked().is_empty());

    // Other keys from the app are a new question.
    app.bind("b", "Ctrl+F11");
    app.expect("b", BindingState::Active, Some("Ctrl+F11"));
    assert_eq!(bus.asked(), ["b"]);
    app.unbind("b");
    wait_until("the removal", || !bus.desktop.lock().list.contains_key("b"));
    app.expect("a", BindingState::Active, Some("Ctrl+F9"));
}

#[test]
#[ignore = "starts a dbus-daemon"]
fn a_renamed_binding_keeps_the_keys_of_the_user() {
    let bus = Bus::start();
    let (old, new) = ("command:soundpad.stop_all", "command:soundboard.stop_all");
    {
        let app = bus.app();
        app.bind(old, "Ctrl+F9");
        app.expect(old, BindingState::Active, Some("Ctrl+F9"));
        bus.edit(old, "Meta+K");
        app.expect(old, BindingState::Active, Some("Meta+K"));
    }
    bus.asked();
    let app = bus.app();
    let spec = HotkeySpec::new(new, keys("Ctrl+F9"), "Test");
    app.hub
        .update(true, |router, _| router.insert(spec, vec![KIND]))
        .unwrap();
    app.expect(new, BindingState::Active, Some("Meta+K"));
    assert!(bus.asked().is_empty());
    // A desktop where the user assigns the keys in a file needs the name that it has.
    assert_eq!(app.hub.desktop_id(new).as_deref(), Some(old));
    assert_eq!(app.hub.desktop_id("command:a.b").unwrap(), "command:a.b");
    bus.press(old, true);
    app.hears(new, HotkeyState::Pressed);
}

#[test]
#[ignore = "starts a dbus-daemon"]
fn tells_a_refusal_from_keys_the_user_removed() {
    let bus = Bus::start();
    bus.desktop.lock().refuses = true;
    {
        let app = bus.app();
        app.bind("a", "Ctrl+F9");
        app.expect("a", BindingState::Failed, None);
        // Allowed later, in the settings, and then removed there.
        bus.edit("a", "Ctrl+F2");
        app.expect("a", BindingState::Active, Some("Ctrl+F2"));
        bus.edit("a", "");
        app.expect("a", BindingState::Disabled, None);
        // The desktop's settings list F13 under the name that the key map has for it.
        app.bind("b", "F13");
        app.expect("b", BindingState::Failed, None);
        let status = app.settle();
        let reason = &status.binding("b").unwrap().reason;
        let is_renamed = Layout::read(None).is_renamed(Key::F13);
        assert_eq!(
            reason.contains("calls F13 \"Tools\""),
            is_renamed,
            "{reason}"
        );
    }
    bus.asked();
    let app = bus.app();
    app.bind("a", "Ctrl+F9");
    app.expect("a", BindingState::Disabled, None);
    assert!(bus.asked().is_empty());
}

#[test]
#[ignore = "starts a dbus-daemon"]
fn an_unanswered_question_is_asked_again_next_time() {
    let bus = Bus::start();
    bus.desktop.lock().hangs = true;
    {
        let app = bus.app();
        app.bind("a", "Ctrl+F9");
        app.expect("a", BindingState::WaitingForUser, None);
    }
    assert_eq!(bus.asked(), ["a"]);
    let app = bus.app();
    app.bind("a", "Ctrl+F9");
    app.expect("a", BindingState::Active, Some("Ctrl+F9"));
    assert_eq!(bus.asked(), ["a"]);
}

#[test]
#[ignore = "starts a dbus-daemon"]
fn replacing_everything_removes_leftovers() {
    let bus = Bus::start();
    {
        let app = bus.app();
        app.bind("a", "Ctrl+F9");
        app.bind("old", "Ctrl+F10");
        app.settle();
    }
    let app = bus.app();
    let spec = HotkeySpec::new("a", keys("Ctrl+F9"), "Test");
    app.hub
        .update(true, |router, _| router.insert(spec, vec![KIND]))
        .unwrap();
    app.settle();
    assert_eq!(
        bus.desktop.lock().list,
        Keys::from([("a".into(), "Ctrl+F9".into())])
    );
}

#[test]
#[ignore = "starts a dbus-daemon"]
fn survives_a_restart_of_the_portal() {
    let bus = Bus::start();
    let app = bus.app();
    app.bind("a", "Ctrl+F9");
    app.settle();
    bus.press("a", true);
    app.hears("a", HotkeyState::Pressed);
    bus.connection.release_name(DESTINATION).unwrap();
    app.hears("a", HotkeyState::Released);
    app.expect("a", BindingState::Failed, None);
    bus.desktop.lock().open = None;
    bus.connection.request_name(DESTINATION).unwrap();
    app.expect("a", BindingState::Active, Some("Ctrl+F9"));
    bus.press("a", true);
    app.hears("a", HotkeyState::Pressed);
}

#[test]
#[ignore = "starts a dbus-daemon"]
fn failed_registrations_leave_no_connection_behind() {
    let bus = Bus::start();
    bus.desktop.lock().unknown_app = true;
    let app = bus.app();
    for round in 1..=6 {
        let keys = format!("Ctrl+F{round}");
        app.bind("a", &keys);
        app.expect("a", BindingState::Failed, None);
        wait_until("the registration", || {
            bus.desktop.lock().registrations >= round
        });
    }
    let status = app.settle();
    let reason = &status.bindings[0].reason;
    assert!(reason.contains("dev.rizzy.deck.test.desktop"), "{reason}");
    wait_until("the end of the connections", || {
        // The desktop. The senders here, in the backend, in its worker and in what lifts shortcuts.
        bus.connections() == 1 && app.orders.sender_count() == 4
    });

    // It works once the entry is installed.
    bus.desktop.lock().unknown_app = false;
    app.bind("a", "Ctrl+F9");
    app.expect("a", BindingState::Active, Some("Ctrl+F9"));
    assert_eq!((bus.connections(), app.orders.sender_count()), (3, 5));
}

#[test]
#[ignore = "starts a dbus-daemon"]
fn says_that_there_is_no_portal() {
    let bus = Bus::start();
    bus.connection.release_name(DESTINATION).unwrap();
    let app = bus.app();
    app.bind("a", "Ctrl+F9");
    app.expect("a", BindingState::Failed, None);
    let status = app.settle();
    assert!(
        status.bindings[0].reason.contains("no portal"),
        "{status:?}"
    );
    assert!(!status.backends[0].available);
}

fn entry_config(program: &str) -> HotkeyConfig {
    HotkeyConfig::new(APP, "Test").with_desktop_entry(crate::DesktopEntry {
        program: program.into(),
        icon: "test".to_owned(),
        hidden: true,
    })
}

#[test]
fn the_entry_follows_the_program_to_another_place() {
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join(format!("applications/{APP}.desktop"));
    let read = || std::fs::read_to_string(&file).unwrap();

    assert!(install_entry_in(home.path(), &[], &entry_config("/old/build/app")).unwrap());
    assert!(read().contains("Exec=\"/old/build/app\"\n"));
    // Nothing to do while it is right.
    assert!(!install_entry_in(home.path(), &[], &entry_config("/old/build/app")).unwrap());
    // The build moved: the desktop would not know an entry whose program is gone.
    assert!(install_entry_in(home.path(), &[], &entry_config("/new/build/app")).unwrap());
    assert!(read().contains("Exec=\"/new/build/app\"\n") && !read().contains("/old/"));
}

#[test]
fn an_entry_of_somebody_else_stays() {
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join(format!("applications/{APP}.desktop"));
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let theirs = "[Desktop Entry]\nType=Application\nName=Test\nExec=/usr/bin/app\nIcon=test\nCategories=Utility;\n";
    std::fs::write(&file, theirs).unwrap();
    assert!(!install_entry_in(home.path(), &[], &entry_config("/new/build/app")).unwrap());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), theirs);

    // Nor is one written beside an entry that the system has.
    let ours = tempfile::tempdir().unwrap();
    let places = [home.path().to_owned()];
    assert!(!install_entry_in(ours.path(), &places, &entry_config("/new/build/app")).unwrap());
    assert!(!ours.path().join("applications").exists());
}

#[test]
#[ignore = "starts a dbus-daemon"]
fn a_shortcut_is_away_while_the_deck_presses_its_key() {
    let bus = Bus::start();
    let app = bus.app();
    app.bind("a", "F13");
    app.bind("b", "Ctrl+F13");
    app.bind("c", "F14");
    app.expect("c", BindingState::Active, Some("F14"));
    assert!(bus.calls().is_empty());
    app.tap(Key::F13);
    let through = [
        "off a",
        "off b",
        "F13 down",
        "on a with its keys and 2",
        "on b with its keys and 2",
        "F13 up",
    ];
    assert_eq!(bus.calls(), through);
    // So the next press is the user's, at once.
    bus.press("a", true);
    app.hears("a", HotkeyState::Pressed);
    // Nobody's key is not worth a call.
    app.tap(Key::A);
    assert_eq!(bus.calls(), ["A down", "A up"]);
    let effect = app.hub.own_input().effect(None);
    assert_eq!(effect, Some(ON_KDE));

    // The user chose other keys, and several.
    bus.edit("c", "F15, Meta+K");
    let own = app.hub.own_input();
    wait_until("the change", || own.could_run(Key::K));
    assert!(own.could_run(Key::F15) && !own.could_run(Key::F14));
    app.tap(Key::F15);
    let through = ["off c", "F15 down", "on c with its keys and 2", "F15 up"];
    assert_eq!(bus.calls(), through);
}

#[test]
#[ignore = "starts a dbus-daemon"]
fn a_lone_modifier_comes_back_after_its_release() {
    let bus = Bus::start();
    let app = bus.app();
    app.bind("a", "F13");
    app.expect("a", BindingState::Active, Some("F13"));
    bus.edit("a", "ControlRight");
    let own = app.hub.own_input();
    wait_until("the change", || own.could_run(Key::ControlRight));
    app.tap(Key::ControlRight);
    let through = [
        "off a",
        "ControlRight down",
        "ControlRight up",
        "on a with its keys and 2",
    ];
    assert_eq!(bus.calls(), through);
}

#[test]
#[ignore = "starts a dbus-daemon"]
fn keys_in_words_of_another_language_are_known_by_what_was_asked_for() {
    let bus = Bus::start();
    bus.desktop.lock().is_foreign = true;
    let app = bus.app();
    app.bind("a", "F13");
    wait_until("the shortcut", || {
        app.settle().bindings[0].state == BindingState::Active
    });
    let own = app.hub.own_input();
    assert!(own.could_run(Key::F13) && !own.could_run(Key::A));
    // The same key with a modifier is known by its number.
    bus.edit("a", "Ctrl+F13");
    app.expect("a", BindingState::Active, Some("Ctrl+F13"));
    assert!(!own.could_run(Key::A));
    app.tap(Key::F13);
    assert_eq!(bus.calls()[0], "off a");
    // Another one that the user chose: nobody can say what it is, so every key may be it.
    bus.desktop.lock().other_word = Some("F14");
    bus.edit("a", "F14");
    wait_until("the change", || own.could_run(Key::A));
    app.tap(Key::F13);
    let through = ["off a", "F13 down", "on a with its keys and 2", "F13 up"];
    assert_eq!(bus.calls(), through);
}

#[test]
#[ignore = "starts a dbus-daemon"]
fn a_service_that_does_not_know_the_shortcut_leaves_it_to_the_count() {
    let bus = Bus::start();
    bus.desktop.lock().is_strange = true;
    let app = bus.app();
    app.bind("a", "F13");
    app.expect("a", BindingState::Active, Some("F13"));
    app.tap(Key::F13);
    assert_eq!(bus.calls(), ["F13 down", "F13 up"]);
    // Without keys from the service, the desktop's words are all there is.
    bus.press("a", true);
    bus.press("a", false);
    assert!(app.is_quiet());
    bus.press("a", true);
    app.hears("a", HotkeyState::Pressed);
}

#[test]
#[ignore = "starts a dbus-daemon"]
fn a_shortcut_comes_back_after_a_timeout() {
    let bus = Bus::start();
    let app = bus.app();
    app.bind("a", "F13");
    app.expect("a", BindingState::Active, Some("F13"));
    bus.desktop.lock().delay = Duration::from_millis(400);
    app.tap(Key::F13);
    // The late answer switched it off, and it came back after that.
    wait_until("the return", || {
        let desktop = bus.desktop.lock();
        let calls: Vec<_> = desktop.calls.iter().map(String::as_str).collect();
        let place = |what: &str| calls.iter().position(|call| *call == what);
        let (off, on) = (place("off a"), place("on a with its keys and 2"));
        off.is_some() && off < on && desktop.away.is_empty()
    });
    // It was not lifted in time, so the key came back as an activation.
    bus.press("a", true);
    bus.press("a", false);
    assert!(app.is_quiet());
}

#[test]
#[ignore = "starts a dbus-daemon"]
fn a_shortcut_that_does_not_come_back_is_bound_again() {
    let bus = Bus::start();
    let app = bus.app();
    app.bind("a", "F13");
    app.expect("a", BindingState::Active, Some("F13"));
    let sessions = bus.desktop.lock().sessions;
    bus.desktop.lock().loses_keys = true;
    app.tap(Key::F13);
    wait_until("the new session", || {
        let desktop = bus.desktop.lock();
        desktop.sessions > sessions && desktop.away.is_empty() && desktop.open.is_some()
    });
    app.expect("a", BindingState::Active, Some("F13"));
    bus.press("a", true);
    app.hears("a", HotkeyState::Pressed);
}

#[test]
#[ignore = "starts a dbus-daemon"]
fn nothing_comes_back_after_its_session() {
    let bus = Bus::start();
    let app = bus.app();
    app.bind("a", "F13");
    app.expect("a", BindingState::Active, Some("F13"));
    app.tap_with(Key::F13, &|| {
        app.unbind("a");
        wait_until("the removal", || bus.desktop.lock().list.is_empty());
    });
    assert_eq!(bus.calls(), ["off a", "F13 down", "F13 up"]);
    assert!(!app.hub.own_input().could_run(Key::F13));
}

#[test]
#[ignore = "starts a dbus-daemon"]
fn another_desktop_says_when_the_key_was_pressed() {
    let bus = Bus::start();
    bus.connection.release_name("org.kde.kglobalaccel").unwrap();
    let app = bus.app();
    app.bind("a", "F13");
    app.expect("a", BindingState::Active, Some("F13"));
    let kept = KeyEffect {
        reaches_app: false,
        ends_hold: false,
    };
    assert_eq!(app.hub.own_input().effect(None), Some(kept));
    let pressed = u64::from(app.clock.load(Ordering::SeqCst));
    app.tap(Key::F13);
    assert_eq!(bus.calls(), ["F13 down", "F13 up"]);
    app.clock.fetch_add(3000, Ordering::SeqCst);
    // However late it comes.
    bus.press_at("a", true, pressed);
    bus.press_at("a", false, pressed + 5);
    assert!(app.is_quiet());
    // The user pressed it right after the deck.
    bus.press_at("a", true, pressed + 20);
    app.hears("a", HotkeyState::Pressed);
}

/// The app follows the user to other keys, and then the user goes back to KDE's default, which is what
/// the app asked for at first.
#[test]
#[ignore = "starts a dbus-daemon"]
fn the_default_of_the_desktop_is_not_always_what_the_app_wants() {
    let bus = Bus::start();
    let app = bus.app();
    let own = app.hub.own_input();
    app.bind("a", "F9");
    app.expect("a", BindingState::Active, Some("F9"));
    bus.edit("a", "F10");
    app.expect("a", BindingState::Active, Some("F10"));
    app.bind("a", "F10");
    app.expect("a", BindingState::Active, Some("F10"));
    assert_eq!(bus.asked(), ["a"], "the entry is still the first one");
    bus.edit("a", "F9");
    app.expect("a", BindingState::Active, Some("F9"));
    assert!(own.could_run(Key::F9) && !own.could_run(Key::F10));
    app.tap(Key::F9);
    let through = ["off a", "F9 down", "on a with its keys and 2", "F9 up"];
    assert_eq!(bus.calls(), through);

    // The same with a word that nobody can read.
    app.bind("b", "F13");
    app.expect("b", BindingState::Active, Some("F13"));
    bus.edit("b", "F11");
    app.expect("b", BindingState::Active, Some("F11"));
    app.bind("b", "F11");
    app.expect("b", BindingState::Active, Some("F11"));
    bus.desktop.lock().is_foreign = true;
    bus.edit("b", "F13");
    wait_until("the change", || own.could_run(Key::F13));
    bus.calls();
    app.tap(Key::F13);
    assert_eq!(bus.calls()[..2], ["off b", "F13 down"]);
}

#[test]
#[ignore = "starts a dbus-daemon"]
fn a_modifier_alone_is_read_as_both_of_its_keys() {
    let bus = Bus::start();
    let app = bus.app();
    app.bind("a", "F9");
    app.expect("a", BindingState::Active, Some("F9"));
    bus.edit("a", "Meta");
    let own = app.hub.own_input();
    wait_until("the change", || own.could_run(Key::MetaRight));
    app.tap(Key::MetaLeft);
    let through = [
        "off a",
        "MetaLeft down",
        "MetaLeft up",
        "on a with its keys and 2",
    ];
    assert_eq!(bus.calls(), through);
}

#[test]
#[ignore = "starts a dbus-daemon"]
fn a_key_that_the_desktop_takes_for_the_same_is_lifted_too() {
    let bus = Bus::start();
    let app = bus.app();
    app.bind("a", "Ctrl+Numpad1");
    app.expect("a", BindingState::Active, Some("Ctrl+Numpad1"));
    for key in [Key::Digit1, Key::Numpad1, Key::End] {
        app.tap(key);
        assert_eq!(bus.calls()[0], "off a", "{key}");
    }
    app.tap(Key::Digit2);
    assert_eq!(bus.calls(), ["2 down", "2 up"]);
}

/// As it may be right after the login.
#[test]
#[ignore = "starts a dbus-daemon"]
fn a_service_that_is_slow_is_asked_again() {
    let bus = Bus::start();
    bus.desktop.lock().slow_answers = Duration::from_millis(700);
    let app = bus.app();
    app.bind("a", "F13");
    app.expect("a", BindingState::Active, Some("F13"));
    // Slower than a key would wait for, but nothing waits here.
    app.tap(Key::F13);
    assert_eq!(bus.calls()[0], "off a");

    bus.desktop.lock().slow_answers = Duration::from_millis(2500);
    app.bind("b", "F14");
    app.expect("b", BindingState::Active, Some("F14"));
    // What it told before is still known.
    let uses = |keys: &str| app.hub.uses_of(keys.parse().unwrap());
    bus.desktop.lock().slow_answers = Duration::ZERO;
    wait_until("the answer", || {
        uses("F14").iter().any(|it| it.effect == ON_KDE)
    });
    assert!(uses("F13")[0].is_exact && uses("F13")[0].effect == ON_KDE);
    bus.calls();
    app.tap(Key::F14);
    assert_eq!(bus.calls()[0], "off b");
}

#[test]
#[ignore = "starts a dbus-daemon"]
fn windows_do_not_wait_for_the_service() {
    let bus = Bus::start();
    let app = bus.app();
    app.bind("a", "F13");
    app.expect("a", BindingState::Active, Some("F13"));
    bus.desktop.lock().delay = Duration::from_millis(200);
    std::thread::scope(|scope| {
        scope.spawn(|| app.tap(Key::F13));
        std::thread::sleep(Duration::from_millis(60));
        let start = Instant::now();
        assert_eq!(app.hub.own_input().effect(None), Some(ON_KDE));
        assert_eq!(app.hub.uses_of(keys("F13")).len(), 1);
        assert!(start.elapsed() < Duration::from_millis(60));
    });
}

#[test]
#[ignore = "starts a dbus-daemon"]
fn says_which_binding_has_a_key_and_what_becomes_of_it() {
    let bus = Bus::start();
    let app = bus.app();
    app.bind("a", "Ctrl+F9");
    app.expect("a", BindingState::Active, Some("Ctrl+F9"));
    bus.edit("a", "Ctrl+F9, F11");
    let own = app.hub.own_input();
    wait_until("the change", || own.could_run(Key::F11));
    let uses = |text: &str| {
        let uses = app.hub.uses_of(keys(text)).into_iter();
        uses.map(|it| (it.id, it.is_exact)).collect::<Vec<_>>()
    };
    assert_eq!(uses("F11"), [("a".to_owned(), true)]);
    assert_eq!(uses("Ctrl+F9"), [("a".to_owned(), true)]);
    assert_eq!(uses("F9"), [("a".to_owned(), false)]);
    assert_eq!(uses("F12"), []);
    // The portal knows it and the service does not.
    bus.desktop.lock().is_strange = true;
    bus.edit("a", "F12");
    wait_until("the change", || !uses("F12").is_empty());
    let kept = KeyEffect {
        reaches_app: false,
        ends_hold: true,
    };
    assert_eq!(app.hub.uses_of(keys("F12"))[0].effect, kept);
}

const ALL_OF_F13: &str = "F13, Ctrl+F13, Shift+F13, Alt+F13, Ctrl+Shift+F13, Ctrl+Alt+F13, \
                          Alt+Shift+F13, Ctrl+Alt+Shift+F13, Meta+F13, Ctrl+Meta+F13, Shift+Meta+F13, \
                          Alt+Meta+F13, Ctrl+Shift+Meta+F13, Ctrl+Alt+Meta+F13, \
                          Alt+Shift+Meta+F13, Ctrl+Alt+Shift+Meta+F13";

#[test]
#[ignore = "starts a dbus-daemon"]
fn one_entry_of_kde_gets_every_combination() {
    let bus = Bus::start();
    {
        let app = bus.app();
        app.bind_all(&[("a", "F13", true)]);
        assert_eq!(app.has("a", 16), []);
        let set = [
            format!("keys a: {ALL_OF_F13}"),
            format!("default a: {ALL_OF_F13}"),
        ];
        assert_eq!(bus.calls(), set, "the keys first");
        assert_eq!(bus.asked(), ["a"], "one question, about one key");
        // The portal reports by entry, whatever the combination was.
        bus.press("a", true);
        app.hears("a", HotkeyState::Pressed);
        bus.press("a", true);
        bus.press("a", false);
        app.hears("a", HotkeyState::Released);
    }
    // A new start changes nothing, and asks nothing.
    let app = bus.app();
    app.bind_all(&[("a", "F13", true)]);
    assert_eq!(app.has("a", 16), []);
    assert!(bus.calls().is_empty() && bus.asked().is_empty());
    // Off again.
    app.bind_all(&[("a", "F13", false)]);
    assert_eq!(app.has("a", 1), []);
    assert_eq!(bus.calls(), ["keys a: F13", "default a: F13"]);
    assert!(bus.asked().is_empty());
}

#[test]
#[ignore = "starts a dbus-daemon"]
fn all_combinations_are_known_in_a_foreign_language() {
    let bus = Bus::start();
    bus.desktop.lock().is_foreign = true;
    let app = bus.app();
    app.bind_all(&[("a", "F13", true)]);
    assert_eq!(app.has("a", 16), []);
    let own = app.hub.own_input();
    assert!(own.could_run(Key::F13) && !own.could_run(Key::A));
}

/// The lift of a macro's own key takes the whole entry away and gives it back as it was.
#[test]
#[ignore = "starts a dbus-daemon"]
fn a_lift_keeps_every_combination() {
    let bus = Bus::start();
    let app = bus.app();
    app.bind_all(&[("a", "F13", true)]);
    assert_eq!(app.has("a", 16), []);
    bus.calls();
    let is_whole = || {
        let desktop = bus.desktop.lock();
        desktop.list["a"] == ALL_OF_F13
            && desktop.defaults["a"] == ALL_OF_F13
            && desktop.away.is_empty()
    };
    // F13 alone. The user may hold Ctrl meanwhile: the entry is away with all of its keys.
    app.tap_with(Key::F13, &|| {
        assert!(bus.desktop.lock().away.contains("a"));
    });
    let through = ["off a", "F13 down", "on a with its keys and 2", "F13 up"];
    assert_eq!(bus.calls(), through);
    assert!(is_whole());

    // Ctrl+F13, which is one of the keys now.
    let own = app.hub.own_input();
    own.press(Key::ControlLeft, &mut Deck(&app, Key::ControlLeft, &|| ()))
        .unwrap();
    app.tap(Key::F13);
    own.release(Key::ControlLeft, &mut Deck(&app, Key::ControlLeft, &|| ()))
        .unwrap();
    let through = [
        "ControlLeft down",
        "off a",
        "F13 down",
        "on a with its keys and 2",
        "F13 up",
        "ControlLeft up",
    ];
    assert_eq!(bus.calls(), through);
    assert!(is_whole() && app.is_quiet());
    let uses = app.hub.uses_of(keys("Ctrl+F13"));
    assert!(uses[0].is_exact && uses[0].effect == ON_KDE);

    // The next press is the user's, and the entry is still whole after a new bind.
    bus.press("a", true);
    app.hears("a", HotkeyState::Pressed);
    app.orders.send(Message::Rebind).unwrap();
    app.hears("a", HotkeyState::Released);
    assert_eq!(app.has("a", 16), []);
    assert!(is_whole() && bus.asked() == ["a"]);
}

/// The service does not know the entry's keys any more: everything is bound again, with all of them.
#[test]
#[ignore = "starts a dbus-daemon"]
fn a_lift_that_fails_brings_every_combination_back() {
    let bus = Bus::start();
    let app = bus.app();
    app.bind_all(&[("a", "F13", true)]);
    assert_eq!(app.has("a", 16), []);
    let sessions = bus.desktop.lock().sessions;
    bus.desktop.lock().loses_keys = true;
    app.tap(Key::F13);
    wait_until("the new session", || {
        let desktop = bus.desktop.lock();
        desktop.sessions > sessions && desktop.away.is_empty() && desktop.open.is_some()
    });
    assert_eq!(app.has("a", 16), []);
    assert_eq!(bus.desktop.lock().list["a"], ALL_OF_F13);
}

#[test]
#[ignore = "starts a dbus-daemon"]
fn what_the_user_removed_in_the_settings_stays_away() {
    let bus = Bus::start();
    let gone = vec![(
        "Ctrl+F13".to_owned(),
        "removed in the desktop's settings".to_owned(),
    )];
    {
        let app = bus.app();
        app.bind_all(&[("a", "F13", true)]);
        assert_eq!(app.has("a", 16), []);
        bus.edit("a", &ALL_OF_F13.replace(" Ctrl+F13,", ""));
        assert_eq!(app.has("a", 15), gone);
        bus.calls();
    }
    let app = bus.app();
    app.bind_all(&[("a", "F13", true)]);
    assert_eq!(app.has("a", 15), gone);
    assert!(bus.calls().is_empty());
    // Off and on is a new wish.
    app.bind_all(&[("a", "F13", false)]);
    app.has("a", 1);
    app.bind_all(&[("a", "F13", true)]);
    assert_eq!(app.has("a", 16), []);
    // Other keys altogether: they are left alone.
    bus.edit("a", "Meta+K");
    app.expect("a", BindingState::Active, Some("Meta+K"));
    bus.calls();
    app.orders.send(Message::Rebind).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    app.expect("a", BindingState::Active, Some("Meta+K"));
    assert!(bus.calls().is_empty() && app.has("a", 1).is_empty());
}

#[test]
#[ignore = "starts a dbus-daemon"]
fn a_combination_of_another_program_is_named_and_tried_again() {
    let bus = Bus::start();
    bus.desktop.lock().taken.push("Ctrl+F13".into());
    let app = bus.app();
    app.bind_all(&[("a", "F13", true)]);
    let taken = [("Ctrl+F13".to_owned(), "another program has it".to_owned())];
    assert_eq!(app.has("a", 15), taken);
    bus.desktop.lock().taken.clear();
    app.orders.send(Message::Rebind).unwrap();
    assert_eq!(app.has("a", 16), []);
}

#[test]
#[ignore = "starts a dbus-daemon"]
fn a_new_shortcut_gets_a_combination_without_a_conflict() {
    let bus = Bus::start();
    let app = bus.app();
    app.bind_all(&[("a", "F13", true)]);
    assert_eq!(app.has("a", 16), []);
    app.bind_all(&[("a", "F13", true), ("b", "Ctrl+F13", false)]);
    assert_eq!(app.has("b", 1), []);
    assert_eq!(app.has("a", 15), []);
    assert!(bus.desktop.lock().conflicts.is_empty());
    assert_eq!(bus.asked(), ["a", "b"]);
    // And back.
    app.bind_all(&[("a", "F13", true)]);
    assert_eq!(app.has("a", 16), []);
    // Between two that are both there.
    app.bind_all(&[("a", "F13", true), ("b", "Ctrl+F13", true)]);
    assert_eq!((app.has("a", 8), app.has("b", 8)), (vec![], vec![]));
    app.bind_all(&[("a", "F13", true), ("b", "Ctrl+F13", false)]);
    assert_eq!((app.has("b", 1), app.has("a", 15)), (vec![], vec![]));
    assert!(bus.desktop.lock().conflicts.is_empty());
}

#[test]
#[ignore = "starts a dbus-daemon"]
fn the_own_keys_work_when_the_service_does_not_answer() {
    let bus = Bus::start();
    bus.desktop.lock().slow_changes = Duration::from_millis(2300);
    let app = bus.app();
    app.bind_all(&[("a", "F13", true)]);
    app.expect("a", BindingState::Active, Some("F13"));
    bus.press("a", true);
    app.hears("a", HotkeyState::Pressed);
    bus.press("a", false);
    app.hears("a", HotkeyState::Released);
    bus.desktop.lock().slow_changes = Duration::ZERO;
    app.orders.send(Message::Rebind).unwrap();
    assert_eq!(app.has("a", 16), []);
}

/// With only a further combination left there, that is the user's choice, and it is not taken away with
/// the option.
#[test]
#[ignore = "starts a dbus-daemon"]
fn a_combination_that_the_user_kept_alone_outlives_the_option() {
    let bus = Bus::start();
    let app = bus.app();
    app.bind_all(&[("a", "F13", true)]);
    assert_eq!(app.has("a", 16), []);
    bus.edit("a", "Ctrl+F13");
    app.expect("a", BindingState::Active, Some("Ctrl+F13"));
    bus.calls();
    app.bind_all(&[("a", "F13", false)]);
    wait_until("the default", || bus.desktop.lock().defaults["a"] == "F13");
    app.expect("a", BindingState::Active, Some("Ctrl+F13"));
    assert_eq!(bus.calls(), ["default a: F13"]);
}

#[test]
#[ignore = "starts a dbus-daemon"]
fn what_the_deck_took_away_comes_back_after_an_interruption() {
    let bus = Bus::start();
    {
        let app = bus.app();
        app.bind_all(&[("a", "F13", true), ("b", "F14", true)]);
        assert_eq!((app.has("a", 16), app.has("b", 16)), (vec![], vec![]));
        bus.calls();
        bus.desktop.lock().refuses_defaults = true;
        // One that fails does not keep the other from its turn.
        app.bind_all(&[("a", "F13", false), ("b", "F14", false)]);
        assert_eq!((app.has("a", 1), app.has("b", 1)), (vec![], vec![]));
        assert_eq!(bus.calls(), ["keys a: F13", "keys b: F14"]);
        assert_eq!(bus.desktop.lock().defaults["a"], ALL_OF_F13);
    }
    // The next start knows whose doing it was.
    bus.desktop.lock().refuses_defaults = false;
    let app = bus.app();
    app.bind_all(&[("a", "F13", true), ("b", "F14", false)]);
    assert_eq!((app.has("a", 16), app.has("b", 1)), (vec![], vec![]));
    assert_eq!(bus.desktop.lock().defaults["b"], "F14");
}

#[test]
#[ignore = "starts a dbus-daemon"]
fn a_change_that_failed_is_tried_again_without_a_new_session() {
    let bus = Bus::start();
    let app = bus.app();
    app.bind_all(&[("a", "F13", true)]);
    assert_eq!(app.has("a", 16), []);
    bus.desktop.lock().refuses_defaults = true;
    app.bind_all(&[("a", "F13", false)]);
    assert_eq!(app.has("a", 1), []);
    let sessions = bus.desktop.lock().sessions;
    bus.desktop.lock().refuses_defaults = false;
    wait_until("the default", || bus.desktop.lock().defaults["a"] == "F13");
    assert_eq!(bus.desktop.lock().sessions, sessions);
}

/// GNOME has one key for each entry.
#[test]
#[ignore = "starts a dbus-daemon"]
fn on_gnome_each_combination_is_a_shortcut_of_its_own() {
    let bus = Bus::start();
    bus.connection.release_name("org.kde.kglobalaccel").unwrap();
    let app = bus.app_on(true);
    app.bind_all(&[("a", "Ctrl+F13", true)]);
    assert_eq!(app.has("a", 8), []);
    let asked = "a+a+shift+a+alt+a+alt+shift+a+meta+a+shift+meta+a+alt+meta+a+alt+shift+meta";
    assert_eq!(bus.asked(), [asked]);
    let list = |id: &str| bus.desktop.lock().list.get(id).cloned();
    assert_eq!(list("a+alt+shift").as_deref(), Some("Ctrl+Alt+Shift+F13"));
    // They are one shortcut: it is held until any of them says that the key is up.
    bus.press("a", true);
    app.hears("a", HotkeyState::Pressed);
    bus.press("a+shift", true);
    bus.press("a+shift", false);
    app.hears("a", HotkeyState::Released);
    bus.press("a", false);
    assert!(app.is_quiet());
    // The user did not allow one of them.
    bus.edit("a+alt", "");
    let missing = app.has("a", 7);
    assert_eq!(missing[0].0, "Ctrl+Alt+F13");
    // The deck's own press of a combination is dropped.
    let pressed = u64::from(app.clock.load(Ordering::SeqCst));
    app.tap(Key::F13);
    bus.press_at("a+shift", true, pressed);
    bus.press_at("a+shift", false, pressed + 5);
    assert!(app.is_quiet());
    // Without the option the others go.
    app.bind_all(&[("a", "Ctrl+F13", false)]);
    app.has("a", 1);
    wait_until("the removal", || bus.desktop.lock().list.len() == 1);
}
