//! Ids for the two sides of a macOS device.
//!
//! Core Audio shows a headset or a virtual cable as one object with an output and an input scope,
//! each with its own volume. In a [`Graph`](crate::Graph) each side is a node, so that muting the
//! microphone cannot mute the headphones.

use crate::graph::{Direction, NodeId};

/// Set in the id of the recording side. Object ids have 32 bits, and those of processes use the one
/// after.
const RECORDING: u64 = 1 << 40;

/// The node of one side of an audio object.
pub(crate) fn device_side(object: u32, direction: Direction) -> NodeId {
    match direction {
        Direction::Playback => NodeId(object.into()),
        Direction::Recording => NodeId(RECORDING | u64::from(object)),
    }
}

/// The audio object and side of a device's node; `None` for other nodes.
pub(crate) fn split_side(node: NodeId) -> Option<(u32, Direction)> {
    let direction = if node.0 & RECORDING == 0 {
        Direction::Playback
    } else {
        Direction::Recording
    };
    let object = (node.0 & !RECORDING).try_into().ok()?;
    Some((object, direction))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_side_of_a_device_is_a_node() {
        let sides = [Direction::Playback, Direction::Recording];
        let nodes = sides.map(|side| device_side(77, side));
        assert_ne!(nodes[0], nodes[1]);
        assert_eq!(nodes.map(split_side), sides.map(|side| Some((77, side))));
        assert_eq!(split_side(NodeId(1 << 32 | 5)), None, "a process");
    }
}
