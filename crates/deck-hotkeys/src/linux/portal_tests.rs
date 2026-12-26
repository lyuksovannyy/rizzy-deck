use super::*;
use crate::{BindingState, HotkeyEvent, HotkeySpec, HotkeyState, HotkeyStatus};
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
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
}

struct FakeSession(Shared);
#[zbus::interface(name = "org.freedesktop.portal.Session")]
impl FakeSession {
    fn close(&self) {
        self.0.lock().open = None;
    }
}

fn listed(list: &Keys) -> Vec<(String, Options<'static>)> {
    list.iter()
        .map(|(id, keys)| {
            let about = Options::from([("trigger_description", Value::from(keys.clone()))]);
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
        let list = listed(&self.0.lock().list);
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
                    let keys = Shortcut::from_portal_accelerator(&trigger).unwrap();
                    let refused = desktop.refuses || desktop.hangs;
                    let keys = if refused {
                        String::new()
                    } else {
                        keys.to_string()
                    };
                    desktop.list.insert(id, keys);
                }
            }
            if !new.is_empty() {
                desktop.asked.push(new);
            }
            (listed(&desktop.list), std::mem::take(&mut desktop.hangs))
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
        let config = HotkeyConfig::new(APP, "Test").with_state_dir(self.dir.path());
        let hub = Arc::new(Hub::new());
        let portal = Portal::on_bus(&hub, &config, Some(self.address.clone()));
        let orders = portal.orders.clone();
        hub.set_backends(vec![Box::new(portal)]);
        App {
            events: hub.events(),
            hub,
            orders,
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
        let signal = if down { "Activated" } else { "Deactivated" };
        self.emit(signal, &(self.session(), id, 0u64, Options::new()));
    }

    /// The user edits keys in the settings.
    fn edit(&self, id: &str, keys: &str) {
        let list = {
            let mut desktop = self.desktop.lock();
            desktop.list.insert(id.into(), keys.into());
            listed(&desktop.list)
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
}

impl App {
    fn bind(&self, id: &str, shortcut: &str) {
        let spec = HotkeySpec::new(id, keys(shortcut), "Test");
        self.hub
            .update(false, |router, _| router.insert(spec, vec![KIND]))
            .unwrap();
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
            let effective = binding.effective.map(|keys| keys.to_string());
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
        // The desktop. The senders here, in the backend and in its worker.
        bus.connections() == 1 && app.orders.sender_count() == 3
    });

    // It works once the entry is installed.
    bus.desktop.lock().unknown_app = false;
    app.bind("a", "Ctrl+F9");
    app.expect("a", BindingState::Active, Some("Ctrl+F9"));
    assert_eq!((bus.connections(), app.orders.sender_count()), (2, 4));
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
