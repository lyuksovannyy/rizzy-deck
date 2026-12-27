use super::*;
use crate::graph::NodeClass;
use crate::graph::tests::add_node;
use crate::rules::{DeviceRef, MatchField, RoutingRule, Subject};
use parking_lot::Mutex;

/// Processes in memory.
#[derive(Default)]
pub(crate) struct FakeProcesses {
    running: Mutex<HashMap<u32, Process>>,
    variables: Mutex<HashMap<u32, Vec<(String, String)>>>,
    games: Mutex<HashMap<&'static str, Vec<PathBuf>>>,
    /// The numbers that were asked for.
    pub looks: Mutex<Vec<u32>>,
    /// What the last rules wanted.
    pub remembers: Mutex<bool>,
}

impl FakeProcesses {
    /// Starts a program with these arguments, the first of which is its file.
    pub fn start(&self, id: u32, parent: u32, started: u64, name: &str, arguments: &[&str]) {
        let arguments: Vec<_> = arguments.iter().map(|a| (*a).to_owned()).collect();
        let told = Told {
            id,
            parent,
            started,
            name,
            program: arguments.first().map(Path::new),
            arguments: &arguments,
        };
        let drive = |letter| (letter == 'z').then(|| PathBuf::from("/"));
        self.running.lock().insert(id, Process::new(&told, drive));
    }

    /// Ends one. The system gives its children to the first process.
    pub fn end(&self, id: u32) {
        let mut running = self.running.lock();
        running.remove(&id);
        let children = running.values_mut().filter(|p| p.parent == id);
        children.for_each(|child| child.parent = 1);
    }

    pub fn mark(&self, id: u32, name: &str, value: &str) {
        let variable = (name.to_owned(), value.to_owned());
        self.variables.lock().entry(id).or_default().push(variable);
    }

    pub fn has_games(&self, launcher: &'static str, folder: &str) {
        let mut games = self.games.lock();
        games.entry(launcher).or_default().push(folder.into());
    }
}

impl Processes for FakeProcesses {
    fn look(&self, id: u32) -> Option<Process> {
        self.looks.lock().push(id);
        self.running.lock().get(&id).cloned()
    }
    fn started(&self, id: u32) -> Option<u64> {
        self.running.lock().get(&id).map(|p| p.started)
    }
    fn variables(&self, id: u32, names: &[&str]) -> Vec<(String, String)> {
        let mut found = self.variables.lock().get(&id).cloned().unwrap_or_default();
        found.retain(|(name, _)| names.contains(&name.as_str()));
        found
    }
    fn games(&self, launcher: &Launcher) -> Vec<PathBuf> {
        let games = self.games.lock();
        games.get(launcher.name).cloned().unwrap_or_default()
    }
    fn remember(&self, on: bool) {
        *self.remembers.lock() = on;
    }
}

const STEAM: &str = "/home/you/.local/share/Steam/ubuntu12_32/steam";
const LIBRARY: &str = "/srv/games/steamapps/common";

/// Steam with its helper: 10 and 11.
fn with_steam() -> Arc<FakeProcesses> {
    let processes = Arc::new(FakeProcesses::default());
    processes.start(10, 1, 100, "steam", &[STEAM, "-silent"]);
    processes.start(11, 10, 101, "steamwebhelper", &["/opt/steamwebhelper"]);
    processes.has_games("Steam", LIBRARY);
    processes
}

fn stream_of(process: Option<u32>) -> Node {
    let mut graph = Graph::default();
    let id = add_node(&mut graph, 1, "Game", NodeClass::PlaybackStream, &[]);
    let mut node = graph.nodes.remove(&id).unwrap();
    node.app.process_id = process;
    node
}

/// How a process belongs to the launcher of a rule.
fn kin(processes: &Arc<FakeProcesses>, id: u32, pattern: &str) -> Option<Kinship> {
    let mut families = Families::new(processes.clone());
    let family = families.of(&stream_of(Some(id))).map(|(_, family)| family);
    let is = |name: &str| crate::matches_pattern(pattern, name);
    kinship(&AppInfo::default(), family.as_deref(), is)
}

fn launcher(processes: &Arc<FakeProcesses>, id: u32) -> Option<&'static str> {
    let mut families = Families::new(processes.clone());
    let (_, family) = families.of(&stream_of(Some(id)))?;
    launcher_of(&AppInfo::default(), Some(&family)).map(|l| l.name)
}

#[test]
fn a_game_is_below_its_launcher() {
    let processes = with_steam();
    let wrapper = "/home/you/.local/share/Steam/ubuntu12_32/reaper";
    processes.start(12, 10, 200, "reaper", &[wrapper, "SteamLaunch"]);
    processes.start(13, 12, 201, "celeste", &["/elsewhere/celeste"]);
    for pattern in ["Steam", "steam", "st*m", "steam.exe"] {
        let expected = (pattern != "steam.exe").then_some(Kinship::Parent(2));
        assert_eq!(kin(&processes, 13, pattern), expected, "{pattern}");
    }
    assert_eq!(kin(&processes, 13, "Lutris"), None);
    assert_eq!(kin(&processes, 13, "reaper"), Some(Kinship::Parent(1)));
    assert_eq!(kin(&processes, 10, "Steam"), Some(Kinship::Parent(0)));
    assert_eq!(launcher(&processes, 13), Some("Steam"));
    assert_eq!(launcher(&processes, 11), Some("Steam"));
    assert_eq!(launcher(&processes, 10), None, "it was started by nobody");
    // Any program can be the launcher, also one that nobody has heard of.
    processes.start(20, 1, 300, "my-launcher", &["/opt/my-launcher"]);
    processes.start(21, 20, 301, "game", &["/opt/game"]);
    assert_eq!(kin(&processes, 21, "My-Launcher"), Some(Kinship::Parent(1)));
    assert_eq!(launcher(&processes, 21), None);
}

/// Heroic was added to Steam, and has started a game. A rule for either finds it, so the list decides.
#[test]
fn the_nearest_of_two_launchers_has_started_a_game() {
    let processes = with_steam();
    processes.start(20, 10, 200, "heroic", &["/opt/Heroic/heroic"]);
    processes.start(21, 20, 201, "game", &["/opt/game"]);
    // Heroic has it from Steam, and hands it on.
    processes.mark(21, "SteamAppId", "0");
    processes.mark(21, "SteamGameId", "1234567890");
    assert_eq!(kin(&processes, 21, "Heroic"), Some(Kinship::Parent(1)));
    assert_eq!(kin(&processes, 21, "Steam"), Some(Kinship::Parent(2)));
    assert_eq!(launcher(&processes, 21), Some("Heroic Games Launcher"));
    assert_eq!(launcher(&processes, 20), Some("Steam"));
}

#[test]
fn a_launcher_is_found_by_the_name_it_shows() {
    let processes = Arc::new(FakeProcesses::default());
    processes.start(10, 1, 100, "heroic", &["/opt/Heroic/heroic"]);
    processes.start(11, 10, 101, "game", &["/opt/game"]);
    let expected = Some(Kinship::Parent(1));
    assert_eq!(kin(&processes, 11, "Heroic Games Launcher"), expected);
    // A script is called like its file, and not like what runs it.
    processes.start(
        20,
        1,
        200,
        "python3",
        &["/usr/bin/python3", "/usr/bin/lutris"],
    );
    processes.start(21, 20, 201, "game", &["/opt/game"]);
    assert_eq!(kin(&processes, 21, "Lutris"), expected);
}

#[test]
fn numbers_that_were_used_again_are_nobodys_parents() {
    let processes = with_steam();
    // Its launcher had the number 10, and Steam was started later with it.
    processes.start(12, 10, 50, "game", &["/opt/game"]);
    assert_eq!(kin(&processes, 12, "Steam"), None);
    // Started in the same moment is fine.
    processes.start(13, 10, 100, "game", &["/opt/game"]);
    assert_eq!(kin(&processes, 13, "Steam"), Some(Kinship::Parent(1)));
    // One that does not tell its start may be anybody.
    processes.start(20, 1, 0, "steam", &[STEAM]);
    processes.start(21, 20, 300, "game", &["/opt/game"]);
    assert_eq!(kin(&processes, 21, "Steam"), None);
}

#[test]
fn a_loop_and_a_long_line_end() {
    let processes = Arc::new(FakeProcesses::default());
    processes.start(10, 12, 100, "a", &[]);
    processes.start(11, 10, 100, "b", &[]);
    processes.start(12, 11, 100, "c", &[]);
    assert_eq!(kin(&processes, 12, "Steam"), None);
    assert_eq!(kin(&processes, 12, "a"), Some(Kinship::Parent(2)));
    processes.start(1000, 1, 1, "steam", &[STEAM]);
    for id in 1001..=1070 {
        processes.start(id, id - 1, u64::from(id), "sh", &[]);
    }
    assert_eq!(kin(&processes, 1070, "Steam"), None);
    let last = 1000 + MAX_PARENTS as u32;
    assert_eq!(kin(&processes, last, "Steam"), Some(Kinship::Parent(64)));
}

#[test]
fn the_environment_alone_is_enough() {
    let processes = Arc::new(FakeProcesses::default());
    processes.start(20, 1, 200, "game", &["/opt/game"]);
    assert_eq!(kin(&processes, 20, "Steam"), None);
    processes.mark(20, "SteamAppId", "730");
    assert_eq!(kin(&processes, 20, "Steam"), Some(Kinship::Mark));
    assert_eq!(kin(&processes, 20, "Lutris"), None);
    assert_eq!(launcher(&processes, 20), Some("Steam"));
}

#[test]
fn the_folder_alone_is_enough() {
    let processes = Arc::new(FakeProcesses::default());
    processes.has_games("Steam", LIBRARY);
    processes.has_games("Freesm Launcher", "/home/you/.local/share/FreesmLauncher");
    let game = format!("{LIBRARY}/Celeste/Celeste.bin.x86_64");
    processes.start(20, 1, 200, "Celeste.bin.x86", &[&game]);
    assert_eq!(kin(&processes, 20, "Steam"), Some(Kinship::Folder));
    assert_eq!(kin(&processes, 20, "Freesm*"), None);
    // The Java that the launcher has brought.
    let java = "/home/you/.local/share/FreesmLauncher/java/java-runtime-delta/bin/java";
    processes.start(21, 1, 200, "java", &[java, "-Xmx1536m"]);
    assert_eq!(kin(&processes, 21, "freesmlauncher"), Some(Kinship::Folder));
    // The Java of the system, with what is the launcher's.
    let library = "-Djava.library.path=/usr/lib:/home/you/.local/share/FreesmLauncher/natives";
    processes.start(22, 1, 200, "java", &["/usr/lib/jvm/bin/java", library]);
    assert_eq!(kin(&processes, 22, "freesmlauncher"), Some(Kinship::Folder));
    processes.start(
        23,
        1,
        200,
        "java",
        &["/usr/lib/jvm/bin/java", "-cp", "/a:/b"],
    );
    assert_eq!(kin(&processes, 23, "freesmlauncher"), None);
    // The folder itself, and one that only starts like it.
    for file in [LIBRARY, "/srv/games/steamapps/common2/x"] {
        processes.start(24, 1, 200, "x", &[file]);
        assert_eq!(kin(&processes, 24, "Steam"), None, "{file}");
    }
    // A helper of a game may be somewhere else.
    processes.start(25, 20, 201, "helper", &["/opt/helper"]);
    assert_eq!(kin(&processes, 25, "Steam"), Some(Kinship::Folder));
}

#[test]
fn what_games_run_in_is_not_a_game_of_steam() {
    let processes = Arc::new(FakeProcesses::default());
    processes.has_games("Steam", LIBRARY);
    let tools = [
        "Proton - Experimental/files/bin/wine64",
        "Proton 9.0 (Beta)/files/bin/wine64",
        "SteamLinuxRuntime_sniper/pressure-vessel/bin/pv-bwrap",
        "Steamworks Shared/x",
    ];
    for tool in tools {
        processes.start(20, 1, 200, "x", &[&format!("{LIBRARY}/{tool}")]);
        assert_eq!(kin(&processes, 20, "Steam"), None, "{tool}");
    }
    // A game that runs in one of them is.
    let wine = format!("{LIBRARY}/{}", tools[0]);
    let game = r"Z:\srv\games\SteamApps\common\PEAK\PEAK.exe";
    processes.start(21, 1, 200, "PEAK.exe", &[&wine, game]);
    assert_eq!(kin(&processes, 21, "Steam"), Some(Kinship::Folder));
    // On a drive that is not known, nobody can tell.
    let game = r"X:\common\PEAK\PEAK.exe";
    processes.start(22, 1, 200, "PEAK.exe", &[&wine, game]);
    assert_eq!(kin(&processes, 22, "Steam"), None);
    assert_eq!(kin(&processes, 22, "PEAK"), Some(Kinship::Parent(0)));
}

/// Proton brings a program of that name, and Heroic and Lutris run Proton as well.
#[test]
fn the_steam_that_proton_brings_is_not_steam() {
    let processes = Arc::new(FakeProcesses::default());
    let wine = "/home/you/GE-Proton/files/bin/wine64-preloader";
    let stand_in = r"C:\windows\system32\steam.exe";
    processes.start(
        20,
        1,
        200,
        "steam.exe",
        &[wine, stand_in, r"Z:\games\a.exe"],
    );
    processes.start(21, 20, 201, "a.exe", &[wine, r"Z:\games\a.exe"]);
    assert_eq!(kin(&processes, 21, "Steam"), None);
    assert_eq!(kin(&processes, 21, "a"), Some(Kinship::Parent(0)));
    // The one for Windows that runs in Wine is.
    let real = r"C:\Program Files (x86)\Steam\steam.exe";
    processes.start(30, 1, 200, "steam.exe", &[wine, real]);
    processes.start(31, 30, 201, "a.exe", &[wine, r"Z:\games\a.exe"]);
    assert_eq!(kin(&processes, 31, "Steam"), Some(Kinship::Parent(1)));
}

#[test]
fn what_a_process_is_called() {
    let names = |name: &str, arguments: &[&str]| {
        let processes = FakeProcesses::default();
        processes.start(5, 1, 1, name, arguments);
        processes.look(5).unwrap().names
    };
    let script = ["/bin/bash", "-e", "/usr/bin/steam"];
    assert_eq!(names("steam", &script), ["steam", "bash"]);
    assert_eq!(
        names("bash", &["/usr/bin/bash", "/opt/launch.sh", "x"]),
        ["bash", "launch.sh", "launch"]
    );
    // The text of a command is not the name of a file.
    assert_eq!(names("sh", &["/bin/sh", "-c", "/usr/bin/steam"]), ["sh"]);
    let mac = "/Applications/Epic Games Launcher.app/Contents/MacOS/EpicGamesLauncher-Mac";
    assert_eq!(names("Epic", &[mac])[2], "Epic Games Launcher");
    assert!(names("", &[]).is_empty());
}

#[test]
fn a_sandbox_is_enough_and_is_never_looked_up() {
    let processes = with_steam();
    let mut families = Families::new(processes.clone());
    let mut graph = Graph::default();
    let id = add_node(&mut graph, 1, "Game", NodeClass::PlaybackStream, &[]);
    let node = graph.nodes.get_mut(&id).unwrap();
    node.app.app_id = Some("com.valvesoftware.Steam".into());
    assert!(families.of_streams(&graph, 0).is_empty());
    assert!(processes.looks.lock().is_empty());
    let rule = |pattern: &str| RoutingRule::playback(pattern, DeviceRef::Stream).with_children();
    let node = &graph.nodes[&id];
    for (pattern, fits) in [
        ("Steam", true),
        ("com.valvesoftware.steam", true),
        ("Heroic Games Launcher", false),
        ("valvesoftware", false),
    ] {
        assert_eq!(rule(pattern).matches(node), fits, "{pattern}");
    }
    assert_eq!(launcher_of(&node.app, None).map(|l| l.name), Some("Steam"));
}

#[test]
fn a_game_keeps_its_launcher_when_that_ends() {
    let processes = with_steam();
    processes.start(12, 10, 200, "game", &["/opt/game"]);
    let mut graph = Graph::default();
    let add = |graph: &mut Graph, node: u64, process: u32| {
        let id = add_node(graph, node, "Game", NodeClass::PlaybackStream, &[]);
        graph.nodes.get_mut(&id).unwrap().app.process_id = Some(process);
        id
    };
    let first = add(&mut graph, 1, 12);
    let mut families = Families::new(processes.clone());
    let rule = RoutingRule::playback("Steam", DeviceRef::Stream).with_children();
    let mut fits = |graph: &Graph, id: NodeId| {
        let found = families.of_streams(graph, 0);
        rule.matches(Subject::new(&graph.nodes[&id], &found))
    };
    assert!(fits(&graph, first));
    let looks = processes.looks.lock().len();
    for id in [10, 11] {
        processes.end(id);
    }
    // Between the two it plays nothing.
    graph.nodes.remove(&first);
    let other = add(&mut graph, 2, 999);
    assert!(!fits(&graph, other));
    let second = add(&mut graph, 3, 12);
    assert!(fits(&graph, second));
    assert_eq!(processes.looks.lock().len(), looks, "asked once for all");
    // Another program with the number of the game is not the game.
    processes.end(12);
    processes.start(12, 1, 900, "alarm", &["/usr/bin/alarm"]);
    assert!(!fits(&graph, second));
}

#[test]
fn a_launcher_rule_needs_a_name() {
    let processes = with_steam();
    processes.start(12, 10, 200, "game", &["/opt/game"]);
    let mut families = Families::new(processes);
    let node = stream_of(Some(12));
    let family = families.of(&node).unwrap().1;
    let subject = Subject {
        node: &node,
        family: Some(&family),
    };
    let rule = |field| {
        RoutingRule::playback("Steam", DeviceRef::Stream)
            .with_field(field)
            .with_children()
    };
    for field in [MatchField::App, MatchField::Name, MatchField::Binary] {
        assert!(rule(field).matches(subject), "{field:?}");
        assert!(!rule(field).matches(&node), "the family is not known");
        let plain = RoutingRule {
            with_children: false,
            ..rule(field)
        };
        assert!(!plain.matches(subject), "{field:?}");
        let off = RoutingRule {
            enabled: false,
            ..rule(field)
        };
        assert!(!off.matches(subject));
    }
    for field in [MatchField::Role, MatchField::Media] {
        assert!(!rule(field).matches(subject), "{field:?}");
    }
    let recording = RoutingRule {
        direction: crate::Direction::Recording,
        ..rule(MatchField::App)
    };
    assert!(!recording.matches(subject));
}
