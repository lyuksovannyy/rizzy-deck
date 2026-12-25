//! Outputs that exist only in this program, made of taps on what applications play.
//!
//! macOS has no way to move an application to another output. What it has is a tap: a copy of what
//! some processes play, which keeps their sound from the speakers for as long as somebody reads it.
//! Together with a mixer that plays the copy that is as good as an output of its own, and it takes
//! no driver. Other programs cannot see such an output or record from it.
//!
//! This is the bookkeeping: which process belongs to which output, what each tap has to contain, and
//! how the graph looks. The taps themselves are behind [`TapMaker`], so all of it is tested on any
//! system.
//!
//! A tap is made when the first application is moved, since that is when macOS asks the user, and
//! then the question makes sense to them. Until they answer the application goes on as before, and
//! also after they have refused. Who belongs where is kept, so a later change of mind is enough.

use crate::device::DeviceSpec;
use crate::error::{Result, RoutingError};
use crate::graph::{Direction, Graph, Node, NodeClass, NodeId, NodeState};
use crate::ownership::OwnerTag;
use std::collections::{BTreeMap, BTreeSet};

/// Set in the ids of these outputs. Those of devices and processes are below, see
/// [`side`](crate::side).
const VIRTUAL: u64 = 1 << 41;

/// What a tap contains, as audio objects of processes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Contents {
    Only(Vec<u32>),
    /// Everything except these and this program, which would hear itself.
    AllBut(Vec<u32>),
}

/// Why there is no tap.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum NoTap {
    /// The user has been asked, or the system is not ready. Trying again may help.
    NotYet,
    Failed(RoutingError),
}

/// Makes taps. One that is dropped is gone.
pub(crate) trait TapMaker {
    type Tap;
    /// A tap that is found by the name of `spec`. If it `silences` what it contains, that is not
    /// heard elsewhere while the tap is read.
    fn make(
        &self,
        spec: &DeviceSpec,
        contents: &Contents,
        silences: bool,
    ) -> std::result::Result<Self::Tap, NoTap>;
    fn change(&self, tap: &Self::Tap, contents: &Contents) -> std::result::Result<(), NoTap>;
    /// Whether the user lets us make taps, as far as is known. Asks nobody.
    fn is_allowed(&self) -> bool;
}

/// A process that uses sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AudioProcess {
    /// Its audio object. A process gets another one when it stops using sound and starts again.
    pub object: u32,
    pub pid: u32,
}

struct Tap<T> {
    tap: T,
    contents: Contents,
    silences: bool,
}

struct Sink<T> {
    index: u32,
    spec: DeviceSpec,
    owner: OwnerTag,
    /// The processes that it has as well, although they play elsewhere.
    copied: BTreeSet<u32>,
    tap: Option<Tap<T>>,
    /// Why it does not get what it should contain.
    problem: Option<RoutingError>,
}

impl<T> Sink<T> {
    fn id(&self) -> NodeId {
        NodeId(VIRTUAL | u64::from(self.index))
    }
}

/// Where a process belongs.
struct Assigned {
    /// The index of the sink.
    sink: u32,
    /// Tells it from a later process with the same id.
    started: Option<u64>,
}

/// The outputs and who plays into them.
pub(crate) struct Taps<M: TapMaker> {
    maker: M,
    started: fn(u32) -> Option<u64>,
    sinks: Vec<Sink<M::Tap>>,
    next: u32,
    assigned: BTreeMap<u32, Assigned>,
    /// The sink of every process that belongs to no other.
    default: Option<u32>,
    processes: Vec<AudioProcess>,
    /// Why the last request was turned down.
    refused: Option<RoutingError>,
    /// The problem that [`Self::follow`] has told of.
    told: Option<RoutingError>,
}

impl<M: TapMaker> Taps<M> {
    /// `started` tells when a process began, and `None` if there is none.
    pub fn new(maker: M, started: fn(u32) -> Option<u64>) -> Self {
        Self {
            maker,
            started,
            sinks: Vec::new(),
            next: 1,
            assigned: BTreeMap::new(),
            default: None,
            processes: Vec::new(),
            refused: None,
            told: None,
        }
    }

    /// Whether this is a node of ours.
    pub fn is_sink(id: NodeId) -> bool {
        id.0 & VIRTUAL != 0
    }

    /// Why applications cannot be moved, if it was tried.
    pub fn problem(&self) -> Option<&RoutingError> {
        self.sink_problem().or(self.refused.as_ref())
    }

    fn sink_problem(&self) -> Option<&RoutingError> {
        self.sinks.iter().find_map(|sink| sink.problem.as_ref())
    }

    /// Why nobody is heard through this output, although somebody was to play into it.
    pub fn problem_of(&self, id: NodeId) -> Option<RoutingError> {
        let sink = self.sinks.iter().find(|sink| sink.id() == id)?;
        sink.problem.clone()
    }

    pub fn create(&mut self, spec: &DeviceSpec, owner: &OwnerTag) -> NodeId {
        if let Some(sink) = self.sinks.iter().find(|s| s.spec.name == spec.name) {
            return sink.id();
        }
        let sink = Sink {
            index: self.next,
            spec: spec.clone(),
            owner: owner.clone(),
            copied: BTreeSet::new(),
            tap: None,
            problem: None,
        };
        // Never used twice, because the id is the serial.
        self.next += 1;
        let id = sink.id();
        self.sinks.push(sink);
        id
    }

    /// Removes an output. Whoever played into it is heard as before.
    pub fn remove(&mut self, id: NodeId) {
        self.sinks.retain(|sink| sink.id() != id);
        self.assigned
            .retain(|_, to| NodeId(VIRTUAL | u64::from(to.sink)) != id);
        if self
            .default
            .is_some_and(|index| VIRTUAL | u64::from(index) == id.0)
        {
            self.default = None;
        }
        // One less to be left out of the default.
        self.update();
    }

    /// Lets a process play into an output, or with `None` where it does by itself. Tells whether it
    /// does so now, rather than as soon as the user has agreed.
    pub fn assign(&mut self, pid: u32, sink: Option<NodeId>) -> Result<bool> {
        let before = self.assigned.remove(&pid);
        let Some(id) = sink else {
            self.update();
            return Ok(true);
        };
        let index = self.index_of(id)?;
        let assigned = Assigned {
            sink: index,
            started: (self.started)(pid),
        };
        self.assigned.insert(pid, assigned);
        self.update();
        self.refused = self.problem_of(id);
        let Some(error) = self.refused.clone() else {
            return Ok(self.is_ready(index));
        };
        self.assigned.remove(&pid);
        self.assigned.extend(before.map(|to| (pid, to)));
        self.update();
        Err(error)
    }

    /// Lets an output have what these processes play, who are heard as before.
    pub fn copy(&mut self, id: NodeId, processes: BTreeSet<u32>) -> Result<()> {
        let index = self.index_of(id)?;
        if let Some(sink) = self.sinks.iter_mut().find(|sink| sink.index == index) {
            sink.copied = processes;
        }
        self.update();
        self.problem_of(id).map_or(Ok(()), Err)
    }

    /// Makes an output that of every process that is in no other, or none.
    pub fn set_default(&mut self, sink: Option<NodeId>) -> Result<()> {
        let new = sink.map(|id| self.index_of(id)).transpose()?;
        let before = std::mem::replace(&mut self.default, new);
        self.update();
        self.refused = sink.and_then(|id| self.problem_of(id));
        let Some(error) = self.refused.clone() else {
            return Ok(());
        };
        self.default = before;
        self.update();
        Err(error)
    }

    /// Follows the processes of the system, and tries again what did not work or waited for the
    /// user. Tells whether there is another problem than before, or none any more.
    pub fn follow(&mut self, processes: Vec<AudioProcess>) -> bool {
        let started = self.started;
        self.assigned.retain(|pid, to| match started(*pid) {
            // 0 stands for a time that is not known.
            Some(now) => to
                .started
                .is_none_or(|then| then == now || then == 0 || now == 0),
            None => false,
        });
        self.processes = processes;
        self.update();
        let is_permission = |error: &RoutingError| matches!(error, RoutingError::Permission { .. });
        if self.refused.as_ref().is_some_and(is_permission) && self.maker.is_allowed() {
            self.refused = None;
        }
        // Whoever was turned down for another reason knows, and nothing here will change it.
        let refused = self.refused.as_ref().filter(|error| is_permission(error));
        let now = self.sink_problem().or(refused).cloned();
        if now == self.told {
            return false;
        }
        match &now {
            Some(error) => log::warn!("applications cannot be moved: {error}"),
            None => log::info!("applications can be moved again"),
        }
        self.told = now;
        true
    }

    /// Adds the outputs to a graph, and puts the streams where they are heard.
    pub fn show(&self, graph: &mut Graph) {
        let own = std::process::id();
        for node in graph.nodes.values_mut() {
            if node.stream_direction() != Some(Direction::Playback) {
                continue;
            }
            let Some(pid) = node.app.process_id.filter(|pid| *pid != own) else {
                continue;
            };
            let (index, is_chosen) = match self.assigned.get(&pid) {
                Some(to) => (Some(to.sink), true),
                None => (self.default, false),
            };
            let Some(sink) = index.and_then(|index| self.sink(index)) else {
                continue;
            };
            if is_chosen {
                node.target = Some(sink.spec.name.clone());
            }
            if sink.tap.is_some() {
                node.attached_to = Some(sink.id());
            }
        }
        for sink in &self.sinks {
            let id = sink.id();
            let is_used = graph.nodes.values().any(|n| n.attached_to == Some(id));
            let mut node = Node::new(id, NodeClass::Sink);
            node.name.clone_from(&sink.spec.name);
            node.description.clone_from(&sink.spec.description);
            node.is_virtual = true;
            node.owner = Some(sink.owner.clone());
            node.state = match is_used {
                true => NodeState::Running,
                false => NodeState::Idle,
            };
            graph.nodes.insert(id, node);
        }
        if let Some(sink) = self.default.and_then(|index| self.sink(index)) {
            let name = Some(sink.spec.name.clone());
            // Until there is a tap, everybody is heard where they were.
            if sink.tap.is_some() {
                graph.defaults.set(Direction::Playback, name.clone());
            }
            graph.configured_defaults.set(Direction::Playback, name);
        }
    }

    fn sink(&self, index: u32) -> Option<&Sink<M::Tap>> {
        self.sinks.iter().find(|sink| sink.index == index)
    }

    fn index_of(&self, id: NodeId) -> Result<u32> {
        let sink = self.sinks.iter().find(|sink| sink.id() == id);
        let missing = || RoutingError::NotFound(format!("audio device {id}"));
        sink.map(|sink| sink.index).ok_or_else(missing)
    }

    fn is_ready(&self, index: u32) -> bool {
        self.sink(index).is_some_and(|sink| sink.tap.is_some())
    }

    /// The audio objects of the processes that `belongs` picks by their sink.
    fn objects(&self, belongs: impl Fn(u32) -> bool) -> Vec<u32> {
        let is_assigned = |pid| self.assigned.get(&pid).is_some_and(|to| belongs(to.sink));
        self.objects_of(is_assigned)
    }

    fn objects_of(&self, is_wanted: impl Fn(u32) -> bool) -> Vec<u32> {
        let processes = self.processes.iter();
        let mut objects: Vec<u32> = processes
            .filter(|process| is_wanted(process.pid))
            .map(|p| p.object)
            .collect();
        objects.sort_unstable();
        objects
    }

    /// Brings the taps in line with who belongs where. What fails is noted with the output, and
    /// does not keep the others from working.
    fn update(&mut self) {
        for position in 0..self.sinks.len() {
            let index = self.sinks[position].index;
            let copied = &self.sinks[position].copied;
            let mut contents = match self.default == Some(index) {
                true => Contents::AllBut(self.objects(|sink| sink != index)),
                false => Contents::Only(self.objects(|sink| sink == index)),
            };
            // A tap silences everything it has or nothing. Who is copied has to be heard.
            let silences = copied.is_empty();
            if let Contents::Only(objects) = &mut contents {
                objects.extend(self.objects_of(|pid| copied.contains(&pid)));
                objects.sort_unstable();
                objects.dedup();
            }
            let sink = &mut self.sinks[position];
            if sink
                .tap
                .as_ref()
                .is_some_and(|tap| tap.silences != silences)
            {
                // Both have the same name, so the old one goes first.
                sink.tap = None;
            }
            let result = match &mut sink.tap {
                Some(tap) if tap.contents == contents => Ok(()),
                Some(tap) => {
                    let changed = self.maker.change(&tap.tap, &contents);
                    changed.map(|()| tap.contents = contents)
                }
                // Not before somebody plays into it, because it makes macOS ask the user. After
                // that it stays, so that the mixer does not lose its source with every pause.
                None if contents == Contents::Only(Vec::new()) => Ok(()),
                None => {
                    let made = self.maker.make(&sink.spec, &contents, silences);
                    made.map(|tap| {
                        sink.tap = Some(Tap {
                            tap,
                            contents,
                            silences,
                        });
                    })
                }
            };
            sink.problem = match result {
                Ok(()) | Err(NoTap::NotYet) => None,
                Err(NoTap::Failed(error)) => Some(error),
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::tests::add_node;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[derive(Default)]
    struct World {
        /// The contents of each tap by name.
        taps: BTreeMap<String, Contents>,
        refusal: Option<NoTap>,
        made: u32,
        /// Whether the last one silences what it has.
        silences: bool,
    }

    #[derive(Clone, Default)]
    struct Fake(Rc<RefCell<World>>);

    struct Tap(Fake, String);

    impl Drop for Tap {
        fn drop(&mut self) {
            self.0.0.borrow_mut().taps.remove(&self.1);
        }
    }

    impl TapMaker for Fake {
        type Tap = Tap;

        fn make(
            &self,
            spec: &DeviceSpec,
            contents: &Contents,
            silences: bool,
        ) -> std::result::Result<Tap, NoTap> {
            let mut world = self.0.borrow_mut();
            if let Some(refusal) = &world.refusal {
                return Err(refusal.clone());
            }
            world.made += 1;
            world.silences = silences;
            world.taps.insert(spec.name.clone(), contents.clone());
            Ok(Tap(self.clone(), spec.name.clone()))
        }

        fn change(&self, tap: &Tap, contents: &Contents) -> std::result::Result<(), NoTap> {
            let mut world = self.0.borrow_mut();
            world.taps.insert(tap.1.clone(), contents.clone());
            Ok(())
        }

        fn is_allowed(&self) -> bool {
            !matches!(self.0.borrow().refusal, Some(NoTap::Failed(_)))
        }
    }

    fn denied() -> RoutingError {
        RoutingError::Permission {
            what: "record".into(),
            hint: "allow it".into(),
        }
    }

    const SPOTIFY: AudioProcess = AudioProcess { object: 70, pid: 7 };
    const GAME: AudioProcess = AudioProcess { object: 80, pid: 8 };

    struct Rig {
        world: Fake,
        taps: Taps<Fake>,
        music: NodeId,
        system: NodeId,
    }

    impl Rig {
        fn new() -> Self {
            let world = Fake::default();
            // The processes with these ids run, and no others.
            let mut taps = Taps::new(world.clone(), |pid| (pid < 10).then_some(1));
            let owner = OwnerTag::current("test");
            let spec = |name: &str| DeviceSpec::stereo(name, name, Direction::Playback);
            let music = taps.create(&spec("t.channel.music"), &owner);
            let system = taps.create(&spec("t.channel.system"), &owner);
            assert_eq!(music, taps.create(&spec("t.channel.music"), &owner));
            assert!(Taps::<Fake>::is_sink(music) && !Taps::<Fake>::is_sink(NodeId(70)));
            taps.follow(vec![SPOTIFY, GAME]);
            Self {
                world,
                taps,
                music,
                system,
            }
        }

        fn tap(&self, name: &str) -> Option<Contents> {
            let name = format!("t.channel.{name}");
            self.world.0.borrow().taps.get(&name).cloned()
        }

        fn refuse(&self, refusal: Option<NoTap>) {
            self.world.0.borrow_mut().refusal = refusal;
        }

        fn graph(&self) -> Graph {
            let mut graph = Graph::default();
            let speakers = add_node(&mut graph, 1, "speakers", NodeClass::Sink, &[]);
            graph.defaults.sink = Some("speakers".into());
            for process in [SPOTIFY, GAME] {
                let id = u64::from(process.object);
                let id = add_node(&mut graph, id, "app", NodeClass::PlaybackStream, &[]);
                let node = graph.nodes.get_mut(&id).unwrap();
                node.app.process_id = Some(process.pid);
                node.attached_to = Some(speakers);
            }
            self.taps.show(&mut graph);
            graph
        }

        fn device_of(&self, process: AudioProcess) -> NodeId {
            let node = NodeId(process.object.into());
            self.graph().nodes[&node].attached_to.unwrap()
        }
    }

    #[test]
    fn an_application_is_moved_and_back() {
        let mut rig = Rig::new();
        assert_eq!(rig.world.0.borrow().made, 0, "nobody is asked for nothing");
        assert_eq!(rig.taps.assign(SPOTIFY.pid, Some(rig.music)), Ok(true));
        assert_eq!(rig.tap("music"), Some(Contents::Only(vec![70])));
        assert_eq!(rig.device_of(SPOTIFY), rig.music);
        assert_eq!(rig.device_of(GAME), NodeId(1));
        let graph = rig.graph();
        assert_eq!(graph.nodes[&rig.music].name, "t.channel.music");
        assert_eq!(
            graph.nodes[&NodeId(70)].target.as_deref(),
            Some("t.channel.music")
        );

        // To another output: never in both.
        rig.taps.assign(SPOTIFY.pid, Some(rig.system)).unwrap();
        assert_eq!(rig.tap("music"), Some(Contents::Only(vec![])));
        assert_eq!(rig.tap("system"), Some(Contents::Only(vec![70])));
        rig.taps.assign(SPOTIFY.pid, None).unwrap();
        assert_eq!(rig.device_of(SPOTIFY), NodeId(1));
        rig.taps.remove(rig.system);
        assert_eq!(rig.tap("system"), None);
        assert!(rig.taps.assign(SPOTIFY.pid, Some(rig.system)).is_err());
    }

    #[test]
    fn a_process_keeps_its_output_until_it_ends() {
        let mut rig = Rig::new();
        rig.taps.assign(SPOTIFY.pid, Some(rig.music)).unwrap();
        // It pauses, and goes on with another audio object.
        rig.taps.follow(vec![GAME]);
        assert_eq!(rig.tap("music"), Some(Contents::Only(vec![])));
        rig.taps
            .follow(vec![GAME, AudioProcess { object: 71, pid: 7 }]);
        assert_eq!(rig.tap("music"), Some(Contents::Only(vec![71])));
        assert_eq!(rig.world.0.borrow().made, 1, "the mixer keeps its source");

        rig.taps.started = |_| Some(2);
        rig.taps.follow(vec![SPOTIFY]);
        assert_eq!(
            rig.tap("music"),
            Some(Contents::Only(vec![])),
            "another one"
        );
    }

    #[test]
    fn the_default_output_gets_everybody_else() {
        let mut rig = Rig::new();
        rig.taps.set_default(Some(rig.system)).unwrap();
        assert_eq!(rig.tap("system"), Some(Contents::AllBut(vec![])));
        assert_eq!(
            rig.graph().defaults.sink.as_deref(),
            Some("t.channel.system")
        );
        assert_eq!(rig.device_of(GAME), rig.system);
        rig.taps.assign(SPOTIFY.pid, Some(rig.music)).unwrap();
        assert_eq!(rig.tap("system"), Some(Contents::AllBut(vec![70])));
        rig.taps.remove(rig.music);
        assert_eq!(rig.tap("system"), Some(Contents::AllBut(vec![])));
        rig.taps.set_default(None).unwrap();
        assert_eq!(rig.tap("system"), Some(Contents::Only(vec![])));
        assert_eq!(rig.device_of(GAME), NodeId(1));
    }

    #[test]
    fn who_is_copied_is_heard_as_before() {
        let mut rig = Rig::new();
        rig.taps
            .copy(rig.music, BTreeSet::from([SPOTIFY.pid]))
            .unwrap();
        assert_eq!(rig.tap("music"), Some(Contents::Only(vec![70])));
        assert!(!rig.world.0.borrow().silences);
        assert_eq!(rig.device_of(SPOTIFY), NodeId(1));
        rig.taps.copy(rig.music, BTreeSet::new()).unwrap();
        rig.taps.assign(SPOTIFY.pid, Some(rig.music)).unwrap();
        assert_eq!(rig.tap("music"), Some(Contents::Only(vec![70])));
        assert!(rig.world.0.borrow().silences);
        assert_eq!(rig.world.0.borrow().taps.len(), 1);
    }

    #[test]
    fn the_move_waits_for_the_answer_of_the_user() {
        let mut rig = Rig::new();
        rig.refuse(Some(NoTap::NotYet));
        assert_eq!(rig.taps.assign(SPOTIFY.pid, Some(rig.music)), Ok(false));
        assert_eq!(rig.device_of(SPOTIFY), NodeId(1), "still where it was");
        rig.refuse(None);
        rig.taps.follow(vec![SPOTIFY, GAME]);
        assert_eq!(rig.device_of(SPOTIFY), rig.music);
    }

    #[test]
    fn a_refusal_is_told_and_moves_nothing() {
        let mut rig = Rig::new();
        let denied = denied();
        rig.refuse(Some(NoTap::Failed(denied.clone())));
        let result = rig.taps.assign(SPOTIFY.pid, Some(rig.music));
        assert_eq!(result, Err(denied.clone()));
        assert_eq!(rig.taps.problem(), Some(&denied));
        assert_eq!(rig.graph().nodes[&NodeId(70)].target, None);
        assert_eq!(rig.taps.set_default(Some(rig.system)), Err(denied.clone()));
        assert_eq!(rig.graph().defaults.sink.as_deref(), Some("speakers"));

        assert_eq!(
            rig.taps.problem_of(rig.music),
            None,
            "nothing is to be there"
        );
        assert!(rig.taps.follow(vec![SPOTIFY, GAME]));
        assert!(!rig.taps.follow(vec![SPOTIFY, GAME]), "told once");
        rig.refuse(None);
        assert!(rig.taps.follow(vec![SPOTIFY, GAME]), "worth another try");
        assert_eq!(rig.taps.problem(), None);
    }

    #[test]
    fn a_late_refusal_is_told_and_can_be_taken_back() {
        let mut rig = Rig::new();
        rig.refuse(Some(NoTap::NotYet));
        rig.taps.assign(SPOTIFY.pid, Some(rig.music)).unwrap();
        rig.taps.set_default(Some(rig.system)).unwrap();
        assert!(!rig.taps.follow(vec![SPOTIFY, GAME]));
        assert_eq!(rig.graph().defaults.sink.as_deref(), Some("speakers"));

        rig.refuse(Some(NoTap::Failed(denied())));
        assert!(rig.taps.follow(vec![SPOTIFY, GAME]));
        assert_eq!(rig.taps.problem(), Some(&denied()));
        assert_eq!(rig.taps.problem_of(rig.music), Some(denied()));
        assert_eq!(rig.taps.problem_of(rig.system), Some(denied()));
        assert_eq!(rig.device_of(SPOTIFY), NodeId(1), "heard as before");
        assert!(!rig.taps.follow(vec![SPOTIFY, GAME]));

        rig.refuse(None);
        assert!(rig.taps.follow(vec![SPOTIFY, GAME]));
        assert_eq!(rig.taps.problem(), None);
        assert_eq!(rig.taps.problem_of(rig.music), None);
        assert_eq!(rig.device_of(SPOTIFY), rig.music);
        assert_eq!(rig.device_of(GAME), rig.system);
    }

    #[test]
    fn a_request_that_fails_for_good_does_not_ask_for_another_try() {
        let mut rig = Rig::new();
        let broken = RoutingError::Invalid("broken".into());
        rig.refuse(Some(NoTap::Failed(broken.clone())));
        assert!(rig.taps.assign(SPOTIFY.pid, Some(rig.music)).is_err());
        assert!(!rig.taps.follow(vec![SPOTIFY]));
        assert_eq!(rig.taps.problem(), Some(&broken));
    }
}
