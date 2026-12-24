//! The latest graph, shared between whoever updates it and whoever waits for a change.

use crate::backend::GraphEvent;
use crate::graph::Graph;
use deck_core::bus::Bus;
use parking_lot::{Condvar, Mutex};
use std::sync::Arc;
use std::time::Duration;

#[derive(Default)]
pub(crate) struct LiveGraph {
    graph: Mutex<Arc<Graph>>,
    changed: Condvar,
    pub events: Bus<GraphEvent>,
}

impl LiveGraph {
    pub fn get(&self) -> Arc<Graph> {
        self.graph.lock().clone()
    }

    /// Replaces the graph and tells subscribers if it is different.
    pub fn set(&self, graph: Graph) {
        let mut current = self.graph.lock();
        let change = current.diff(&graph);
        if change.is_empty() {
            return;
        }
        *current = Arc::new(graph);
        drop(current);
        self.changed.notify_all();
        self.events.publish(GraphEvent::Changed(change));
    }

    /// Waits until `find` finds something in the graph.
    #[cfg(any(target_os = "linux", test))]
    pub fn wait_for<T>(&self, timeout: Duration, find: impl Fn(&Graph) -> Option<T>) -> Option<T> {
        let deadline = std::time::Instant::now() + timeout;
        let mut graph = self.graph.lock();
        loop {
            if let Some(found) = find(&graph) {
                return Some(found);
            }
            if self.changed.wait_until(&mut graph, deadline).timed_out() {
                return find(&graph);
            }
        }
    }
}

/// Keeps a [`LiveGraph`] up to date on systems without a usable change notification for all of it.
#[cfg(any(windows, target_os = "macos", test))]
pub(crate) struct Poller {
    stop: Option<flume::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[cfg(any(windows, target_os = "macos", test))]
impl Poller {
    /// Reads the graph every `interval` until dropped.
    pub fn start(
        live: Arc<LiveGraph>,
        interval: Duration,
        read: impl Fn() -> crate::Result<Graph> + Send + 'static,
    ) -> std::io::Result<Self> {
        let (stop, stopped) = flume::bounded::<()>(1);
        let run = move || {
            let mut connected = true;
            while matches!(
                stopped.recv_timeout(interval),
                Err(flume::RecvTimeoutError::Timeout)
            ) {
                match read() {
                    Ok(graph) => {
                        if !std::mem::replace(&mut connected, true) {
                            live.events.publish(GraphEvent::Connected);
                        }
                        live.set(graph);
                    }
                    Err(error) => {
                        if std::mem::replace(&mut connected, false) {
                            log::warn!("cannot read the audio graph: {error}");
                            live.set(Graph::default());
                            live.events.publish(GraphEvent::Disconnected);
                        }
                    }
                }
            }
        };
        let thread = std::thread::Builder::new()
            .name("audio-graph".to_owned())
            .spawn(run)?;
        Ok(Self {
            stop: Some(stop),
            thread: Some(thread),
        })
    }
}

#[cfg(any(windows, target_os = "macos", test))]
impl Drop for Poller {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::RoutingError;
    use crate::graph::tests::add_node;
    use crate::graph::{NodeClass, NodeId};

    #[test]
    fn polling_reports_changes_and_outages() {
        let live = Arc::new(LiveGraph::default());
        let events = live.events.subscribe();
        let source: Arc<Mutex<Option<Graph>>> = Arc::default();
        let read = {
            let source = source.clone();
            move || {
                let graph = source.lock().clone();
                graph.ok_or_else(|| RoutingError::Unavailable("off".into()))
            }
        };
        let poller = Poller::start(live.clone(), Duration::from_millis(1), read).unwrap();
        let next = || events.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(next(), GraphEvent::Disconnected);
        let mut graph = Graph::default();
        add_node(&mut graph, 1, "a", NodeClass::Sink, &[]);
        *source.lock() = Some(graph);
        assert_eq!(next(), GraphEvent::Connected);
        assert!(matches!(next(), GraphEvent::Changed(c) if c.added == [NodeId(1)]));
        assert_eq!(live.get().nodes.len(), 1);
        drop(poller);
        assert!(events.is_empty(), "nothing more without changes");
    }

    #[test]
    fn waiting_ends_with_the_change_or_the_timeout() {
        let live = Arc::new(LiveGraph::default());
        let find = |g: &Graph| g.node_by_name("a").map(|n| n.id);
        assert_eq!(live.wait_for(Duration::from_millis(1), find), None);
        let other = live.clone();
        let setter = std::thread::spawn(move || {
            let mut graph = Graph::default();
            add_node(&mut graph, 1, "a", NodeClass::Sink, &[]);
            other.set(graph);
        });
        let found = live.wait_for(Duration::from_secs(5), find);
        assert_eq!(found, Some(NodeId(1)));
        setter.join().unwrap();
    }
}
