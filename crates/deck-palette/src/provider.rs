//! Where rows come from.
//!
//! A [`Provider`] answers on the calling thread, on every keystroke, so it must only look at what is
//! in memory. A [`StreamProvider`] may take its time: it runs on threads of its own and delivers
//! rows as it finds them.

use crate::item::Item;
use crate::query::{Query, Route};
use deck_core::flume;
use parking_lot::{Condvar, Mutex};
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

/// A source that answers at once.
pub trait Provider: Send + Sync {
    /// Identifies it, such as "commands". The user can switch it off by this name.
    fn id(&self) -> &str;

    /// The name shown in the settings.
    fn title(&self) -> &str;

    /// Whether to ask it at all. By default only for queries without a prefix or keyword.
    fn accepts(&self, query: &Query) -> bool {
        *query.route() == Route::Root
    }

    /// Adds the rows for a query. Takes a few hundred microseconds at most.
    fn query(&self, query: &Query, sink: &mut Sink);
}

/// Collects the rows of a [`Provider`].
#[derive(Debug, Default)]
pub struct Sink {
    pub(crate) items: Vec<Item>,
}

impl Sink {
    /// An empty one, for testing providers.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a row.
    pub fn push(&mut self, item: Item) {
        self.items.push(item);
    }

    /// The rows so far.
    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// Takes the rows out.
    pub fn into_items(self) -> Vec<Item> {
        self.items
    }
}

impl Extend<Item> for Sink {
    fn extend<T: IntoIterator<Item = Item>>(&mut self, items: T) {
        self.items.extend(items);
    }
}

/// A source that takes time, such as a server or a file search.
pub trait StreamProvider: Send + Sync {
    /// Identifies it, such as "suggestions". The user can switch it off by this name.
    fn id(&self) -> &str;

    /// The name shown in the settings.
    fn title(&self) -> &str;

    /// Whether to ask it at all. By default only for queries without a prefix or keyword.
    fn accepts(&self, query: &Query) -> bool {
        *query.route() == Route::Root
    }

    /// How long the user must pause before it is asked.
    fn debounce(&self) -> Duration {
        Duration::ZERO
    }

    /// How many queries it can work on at the same time. More than one keeps a call that cannot be
    /// interrupted from holding up the next query.
    fn threads(&self) -> usize {
        1
    }

    /// Finds the rows for a query, on a worker thread. It should return early when
    /// [`Query::is_cancelled`] or when [`StreamSink::push`] says so.
    fn query(&self, query: &Query, sink: &StreamSink);
}

/// Delivers the rows of a [`StreamProvider`].
pub struct StreamSink {
    target: Weak<dyn Deliver>,
    provider: usize,
    generation: u64,
}

/// The query was replaced; nobody wants more rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a newer query replaced this one")]
pub struct Cancelled;

/// The palette, as the workers see it.
pub(crate) trait Deliver: Send + Sync {
    fn deliver(&self, provider: usize, generation: u64, items: Vec<Item>) -> Result<(), Cancelled>;
    fn finished(&self, generation: u64);
}

impl StreamSink {
    pub(crate) fn new(target: Weak<dyn Deliver>, provider: usize, generation: u64) -> Self {
        Self {
            target,
            provider,
            generation,
        }
    }

    /// A sink that sends each batch to a channel, for testing providers.
    pub fn channel() -> (Self, flume::Receiver<Vec<Item>>, Arc<dyn Send + Sync>) {
        struct Channel(flume::Sender<Vec<Item>>);
        impl Deliver for Channel {
            fn deliver(&self, _: usize, _: u64, items: Vec<Item>) -> Result<(), Cancelled> {
                self.0.send(items).map_err(|_| Cancelled)
            }
            fn finished(&self, _: u64) {}
        }
        let (tx, rx) = flume::unbounded();
        let channel = Arc::new(Channel(tx));
        let target: Weak<Channel> = Arc::downgrade(&channel);
        (Self::new(target, 0, 0), rx, channel)
    }

    /// Adds rows to those delivered before, and shows them.
    pub fn push(&self, items: impl IntoIterator<Item = Item>) -> Result<(), Cancelled> {
        let target = self.target.upgrade().ok_or(Cancelled)?;
        target.deliver(self.provider, self.generation, items.into_iter().collect())
    }
}

/// The threads of one [`StreamProvider`]. Only the latest query waits; it pushes out the one before.
pub(crate) struct Worker {
    pub provider: Arc<dyn StreamProvider>,
    slot: Arc<Slot>,
}

struct Slot {
    state: Mutex<SlotState>,
    wake: Condvar,
}

#[derive(Default)]
struct SlotState {
    job: Option<Job>,
    closed: bool,
}

struct Job {
    query: Arc<Query>,
    sink: StreamSink,
    due: Instant,
}

impl Worker {
    pub fn start(provider: Arc<dyn StreamProvider>) -> Self {
        let slot = Arc::new(Slot {
            state: Mutex::default(),
            wake: Condvar::new(),
        });
        for _ in 0..provider.threads().max(1) {
            let (provider, slot) = (provider.clone(), slot.clone());
            let name = format!("palette-{}", provider.id());
            let spawned = std::thread::Builder::new().name(name).spawn(move || {
                while let Some(job) = slot.next() {
                    run(&*provider, &job);
                }
            });
            if let Err(error) = spawned {
                log::error!("cannot start a palette worker: {error}");
            }
        }
        Self { provider, slot }
    }

    /// Queues a query, instead of any that still waits.
    pub fn submit(&self, query: Arc<Query>, sink: StreamSink) {
        let due = Instant::now() + self.provider.debounce();
        self.slot.state.lock().job = Some(Job { query, sink, due });
        self.slot.wake.notify_one();
    }
}

impl Drop for Worker {
    /// Lets the threads end. It does not wait for a call that is under way.
    fn drop(&mut self) {
        let mut state = self.slot.state.lock();
        state.closed = true;
        state.job = None;
        self.slot.wake.notify_all();
    }
}

impl Slot {
    /// Waits for a query that is due.
    fn next(&self) -> Option<Job> {
        let mut state = self.state.lock();
        loop {
            if state.closed {
                return None;
            }
            match state.job.as_ref().map(|job| job.due) {
                None => self.wake.wait(&mut state),
                Some(due) if due <= Instant::now() => {
                    return state.job.take();
                }
                Some(due) => drop(self.wake.wait_until(&mut state, due)),
            }
        }
    }
}

fn run(provider: &dyn StreamProvider, job: &Job) {
    if !job.query.is_cancelled() {
        let done = catch_unwind(AssertUnwindSafe(|| provider.query(&job.query, &job.sink)));
        if done.is_err() {
            log::error!("the palette provider {:?} panicked", provider.id());
        }
    }
    if let Some(target) = job.sink.target.upgrade() {
        target.finished(job.sink.generation);
    }
}

/// A small memory of answers, so that going back to an earlier query is instant.
#[derive(Debug)]
pub(crate) struct Memory<V> {
    entries: VecDeque<(String, V)>,
    capacity: usize,
}

impl<V: Clone> Memory<V> {
    pub fn new(capacity: usize) -> Self {
        Self {
            entries: VecDeque::new(),
            capacity,
        }
    }

    pub fn get(&self, key: &str) -> Option<V> {
        let found = self.entries.iter().find(|(known, _)| known == key);
        found.map(|(_, value)| value.clone())
    }

    pub fn put(&mut self, key: String, value: V) {
        self.entries.retain(|(known, _)| *known != key);
        self.entries.push_back((key, value));
        if self.entries.len() > self.capacity {
            self.entries.pop_front();
        }
    }
}
