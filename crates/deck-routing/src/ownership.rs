//! Marks on the devices this program creates, so that a later run can clean up after a crash.
//!
//! Every created device carries an [`OwnerTag`]: a namespace, the process id, and when that process
//! started. The start time tells a crashed owner from an unrelated program that got the same process
//! id. A device whose owner is gone is *stale* and removed by
//! [`reclaim_stale`](crate::RoutingBackend::reclaim_stale); a device of an owner that still runs is
//! left alone.

use crate::graph::Graph;
use crate::graph::NodeId;
use serde::Serialize;
use std::fmt;
use std::str::FromStr;

/// The namespace of the application itself. Tests use others.
pub const DEFAULT_NAMESPACE: &str = "rizzy-deck";

/// Who created a device.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct OwnerTag {
    /// Which program (or test) it is. Only devices of the own namespace are ever removed.
    pub namespace: String,
    /// The process that created it.
    pub process_id: u32,
    /// When that process started, in a unit of the platform. 0 if unknown.
    pub started: u64,
}

impl OwnerTag {
    /// The tag of this process. Colons in the namespace become dashes.
    pub fn current(namespace: &str) -> Self {
        let process_id = std::process::id();
        Self {
            namespace: namespace.replace(':', "-"),
            process_id,
            started: process_start(process_id).unwrap_or(0),
        }
    }

    /// Whether the owner still runs.
    pub fn is_alive(&self) -> bool {
        self.is_alive_given(process_start(self.process_id))
    }

    fn is_alive_given(&self, started: Option<u64>) -> bool {
        // An unknown start time is no proof of another process.
        started.is_some_and(|now| now == self.started || self.started == 0 || now == 0)
    }
}

impl fmt::Display for OwnerTag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}:{}", self.namespace, self.process_id, self.started)
    }
}

/// A text that is not an owner tag.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("not an owner tag: {0:?}")]
pub struct ParseOwnerError(pub String);

impl FromStr for OwnerTag {
    type Err = ParseOwnerError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let error = || ParseOwnerError(text.to_owned());
        let mut parts = text.split(':');
        let mut next = || parts.next().filter(|p| !p.is_empty()).ok_or_else(error);
        let tag = Self {
            namespace: next()?.to_owned(),
            process_id: next()?.parse().map_err(|_| error())?,
            started: next()?.parse().map_err(|_| error())?,
        };
        if parts.next().is_some() {
            return Err(error());
        }
        Ok(tag)
    }
}

/// The devices that a crashed run of `me`'s namespace left behind.
///
/// `alive` decides whether an owner still runs; pass [`OwnerTag::is_alive`].
pub fn stale_devices(
    graph: &Graph,
    me: &OwnerTag,
    alive: impl Fn(&OwnerTag) -> bool,
) -> Vec<NodeId> {
    let stale = |owner: &OwnerTag| owner.namespace == me.namespace && owner != me && !alive(owner);
    let nodes = graph.nodes.values();
    nodes
        .filter(|n| n.owner.as_ref().is_some_and(stale))
        .map(|n| n.id)
        .collect()
}

/// When a process started: `None` if there is no such process, `Some(0)` if that cannot be told.
#[cfg(target_os = "linux")]
pub(crate) fn process_start(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    parse_stat(&stat)
}

/// The start time of `/proc/<pid>/stat`, unless the process is a zombie.
#[cfg(any(target_os = "linux", test))]
fn parse_stat(stat: &str) -> Option<u64> {
    // The command in parentheses may itself hold spaces and parentheses.
    let (_, rest) = stat.rsplit_once(')')?;
    let mut fields = rest.split_whitespace();
    if matches!(fields.next()?, "Z" | "X") {
        return None;
    }
    // Field 22; the state above is field 3.
    Some(fields.nth(18).and_then(|f| f.parse().ok()).unwrap_or(0))
}

#[cfg(target_os = "macos")]
pub(crate) fn process_start(pid: u32) -> Option<u64> {
    crate::macos::process_start(pid)
}

#[cfg(windows)]
pub(crate) fn process_start(pid: u32) -> Option<u64> {
    crate::windows::process_start(pid)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub(crate) fn process_start(pid: u32) -> Option<u64> {
    (pid == std::process::id()).then_some(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::NodeClass;
    use crate::graph::tests::add_node;

    #[test]
    fn tags_round_trip() {
        let tag = OwnerTag::current("rizzy:deck");
        assert_eq!(tag.namespace, "rizzy-deck");
        assert_eq!(tag.to_string().parse(), Ok(tag.clone()));
        assert!(tag.is_alive());
        for bad in ["", "a", "a:1", "a:b:1", "a:1:2:3", ":1:2"] {
            assert!(bad.parse::<OwnerTag>().is_err(), "{bad}");
        }
    }

    #[test]
    fn a_reused_process_id_is_not_the_owner() {
        let tag = OwnerTag {
            namespace: "n".into(),
            process_id: 5,
            started: 100,
        };
        assert!(tag.is_alive_given(Some(100)));
        assert!(!tag.is_alive_given(Some(200)));
        assert!(!tag.is_alive_given(None));
        assert!(tag.is_alive_given(Some(0)), "cannot tell, so keep it");
    }

    #[test]
    fn stat_with_an_odd_command_name() {
        let stat = |state| {
            format!("7 (a) b (c) {state} 1 7 7 0 -1 4194560 1 0 0 0 1 2 3 4 20 0 1 0 98765 1 1")
        };
        assert_eq!(parse_stat(&stat("S")), Some(98765));
        assert_eq!(parse_stat(&stat("Z")), None);
        assert_eq!(parse_stat("garbage"), None);
    }

    #[test]
    fn only_dead_owners_of_the_namespace_are_stale() {
        let me = OwnerTag::current("mine");
        let tag = |namespace: &str, process_id| OwnerTag {
            namespace: namespace.into(),
            process_id,
            started: 1,
        };
        let mut graph = Graph::default();
        let owners = [
            None,
            Some(me.clone()),
            Some(tag("mine", 1)),
            Some(tag("mine", 2)),
            Some(tag("other", 2)),
        ];
        for (i, owner) in owners.into_iter().enumerate() {
            let id = add_node(&mut graph, i as u64, "x", NodeClass::Sink, &[]);
            graph.nodes.get_mut(&id).unwrap().owner = owner;
        }
        let stale = stale_devices(&graph, &me, |o| o.process_id == 1);
        assert_eq!(stale, [NodeId(3)]);
    }
}
