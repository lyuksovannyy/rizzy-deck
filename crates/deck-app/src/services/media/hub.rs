//! Sharing one open source between everybody who wants it.

use super::MediaError;
use crate::services::state::lock;
use deck_core::bus::{LossySender, lossy_channel};
use deck_core::flume::{self, Receiver, Selector, Sender};
use std::any::Any;
use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Arc, Condvar, Mutex, PoisonError};

/// A source that was opened by the back end that has it.
pub(super) struct Opened<T> {
    pub items: Receiver<T>,
    /// Why it ended, asked after `items` has disconnected.
    pub error: Box<dyn Fn() -> Option<MediaError> + Send>,
    /// Closes the source when dropped.
    pub _guard: Box<dyn Any + Send>,
}

enum Phase {
    Opening,
    Open,
    Ended(Option<MediaError>),
}

struct State<T> {
    phase: Phase,
    /// It is to be closed and opened anew.
    renew: bool,
    /// The source is closed and the place in the hub free again.
    gone: bool,
    subscribers: Vec<(u64, LossySender<T>)>,
    next: u64,
    /// The newest item, for whoever comes later: a screen that stands still sends nothing.
    last: Option<T>,
}

struct Feed<T> {
    state: Mutex<State<T>>,
    changed: Condvar,
    /// Makes the pump look at the subscribers, and at `renew`.
    wake: Sender<()>,
}

impl<T> Feed<T> {
    fn update(&self, change: impl FnOnce(&mut State<T>)) {
        change(&mut lock(&self.state));
        self.changed.notify_all();
    }

    fn wait_until<R>(&self, mut ready: impl FnMut(&mut State<T>) -> Option<R>) -> R {
        let mut state = lock(&self.state);
        loop {
            if let Some(result) = ready(&mut state) {
                return result;
            }
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

type Feeds<K, T> = Arc<Mutex<HashMap<K, Arc<Feed<T>>>>>;

/// Sources that are open now, by key. Each is opened for the first subscriber and closed after the
/// last.
pub(super) struct Hub<K, T> {
    feeds: Feeds<K, T>,
    /// How many items wait for a slow subscriber before the oldest are dropped.
    capacity: usize,
    /// Whether a new subscriber gets the newest item at once.
    replay: bool,
}

impl<K, T> Hub<K, T>
where
    K: Clone + Eq + Hash + Send + 'static,
    T: Clone + Send + 'static,
{
    pub fn new(capacity: usize, replay: bool) -> Self {
        Self {
            feeds: Feeds::default(),
            capacity,
            replay,
        }
    }

    /// The items of the source `key` from now on. `open` opens it, on a thread of its own, unless
    /// it is open already. Blocks until it is.
    pub fn subscribe(
        &self,
        key: K,
        open: impl Fn() -> Result<Opened<T>, MediaError> + Send + 'static,
    ) -> Result<Stream<T>, MediaError> {
        let (sender, items) = lossy_channel(self.capacity);
        let (feed, id) = loop {
            // Held until the subscriber is in the list, or the pump could close the source just
            // before.
            let mut feeds = lock(&self.feeds);
            let feed = match feeds.get(&key) {
                Some(feed) => feed.clone(),
                None => {
                    let feed = self.start(&key, open)?;
                    feeds.insert(key, feed.clone());
                    let id = self.join(&feed, sender);
                    break (feed, id);
                }
            };
            // On its way out: the device may not open twice, so wait until it is closed.
            let ended = matches!(lock(&feed.state).phase, Phase::Ended(_));
            if !ended {
                let id = self.join(&feed, sender);
                break (feed, id);
            }
            drop(feeds);
            feed.wait_until(|state| state.gone.then_some(()));
        };
        // From here on dropping the stream takes the subscription back.
        let stream = Stream {
            items,
            ended: Box::new({
                let feed = feed.clone();
                move || match &lock(&feed.state).phase {
                    Phase::Ended(error) => error.clone(),
                    Phase::Opening | Phase::Open => None,
                }
            }),
            subscription: Subscription {
                leave: Some(Box::new({
                    let feed = feed.clone();
                    move || {
                        feed.update(|state| state.subscribers.retain(|(other, _)| *other != id));
                        let _ = feed.wake.try_send(());
                    }
                })),
            },
        };
        feed.wait_until(|state| match &state.phase {
            Phase::Opening => None,
            Phase::Open => Some(Ok(())),
            Phase::Ended(error) => Some(Err(error.clone().unwrap_or(MediaError::Ended))),
        })?;
        Ok(stream)
    }

    /// Adds a subscriber and returns its number.
    fn join(&self, feed: &Feed<T>, sender: LossySender<T>) -> u64 {
        let mut state = lock(&feed.state);
        if let Some(last) = state.last.clone().filter(|_| self.replay) {
            let _ = sender.send(last);
        }
        let id = state.next;
        state.next += 1;
        state.subscribers.push((id, sender));
        id
    }

    fn start(
        &self,
        key: &K,
        open: impl Fn() -> Result<Opened<T>, MediaError> + Send + 'static,
    ) -> Result<Arc<Feed<T>>, MediaError> {
        let (wake, woken) = flume::bounded(1);
        let feed = Arc::new(Feed {
            state: Mutex::new(State {
                phase: Phase::Opening,
                renew: false,
                gone: false,
                subscribers: Vec::new(),
                next: 0,
                last: None,
            }),
            changed: Condvar::new(),
            wake,
        });
        let pump = Pump {
            feeds: self.feeds.clone(),
            key: key.clone(),
            feed: feed.clone(),
        };
        std::thread::Builder::new()
            .name("media source".into())
            .spawn(move || pump.run(open, &woken))
            .map_err(|error| MediaError::Failed(error.to_string()))?;
        Ok(feed)
    }

    /// Opens those sources that are open anew, for options that count only then. Whoever has one
    /// notices nothing but a short stillness.
    pub fn renew(&self, which: impl Fn(&K) -> bool) {
        let feeds = lock(&self.feeds);
        for (_, feed) in feeds.iter().filter(|(key, _)| which(key)) {
            lock(&feed.state).renew = true;
            let _ = feed.wake.try_send(());
        }
    }

    /// How many sources are open.
    pub fn len(&self) -> usize {
        lock(&self.feeds).len()
    }
}

/// Passes the items of one source on. Whatever happens, the place in the hub is free afterwards.
struct Pump<K: Eq + Hash, T> {
    feeds: Feeds<K, T>,
    key: K,
    feed: Arc<Feed<T>>,
}

impl<K: Eq + Hash, T: Clone + Send> Pump<K, T> {
    fn run(self, open: impl Fn() -> Result<Opened<T>, MediaError>, woken: &Receiver<()>) {
        enum Next<T> {
            Item(T),
            Look,
            End,
        }
        let mut opened = match open() {
            Ok(opened) => opened,
            Err(error) => {
                self.end(Some(error));
                return;
            }
        };
        self.feed.update(|state| state.phase = Phase::Open);
        loop {
            let next = Selector::new()
                .recv(&opened.items, |item| item.map_or(Next::End, Next::Item))
                .recv(woken, |_| Next::Look)
                .wait();
            match next {
                Next::Item(item) => {
                    let mut state = lock(&self.feed.state);
                    for (_, subscriber) in &state.subscribers {
                        let _ = subscriber.send(item.clone());
                    }
                    state.last = Some(item);
                }
                Next::Look => {
                    // The hub first, as in `subscribe`, so that nobody joins in between.
                    let feeds = lock(&self.feeds);
                    let mut state = lock(&self.feed.state);
                    if state.subscribers.is_empty() {
                        state.phase = Phase::Ended(None);
                        break;
                    }
                    if std::mem::take(&mut state.renew) {
                        drop((state, feeds));
                        // It may have ended just now, and `woken` came first. One that the user
                        // has stopped must not be opened again.
                        if opened.items.is_disconnected() && opened.items.is_empty() {
                            self.end((opened.error)());
                            break;
                        }
                        // Closed first, because a device may not open twice. Everybody keeps the last
                        // picture until then.
                        drop(opened);
                        opened = match open() {
                            Ok(opened) => opened,
                            Err(error) => {
                                self.end(Some(error));
                                return;
                            }
                        };
                    }
                }
                Next::End => {
                    self.end((opened.error)());
                    break;
                }
            }
        }
        // Closed before the place is free, because a device may not open twice.
        drop(opened);
    }

    fn end(&self, error: Option<MediaError>) {
        self.feed.update(|state| {
            state.phase = Phase::Ended(error);
            state.subscribers.clear();
            state.last = None;
        });
    }
}

impl<K: Eq + Hash, T> Drop for Pump<K, T> {
    fn drop(&mut self) {
        lock(&self.feeds).remove(&self.key);
        self.feed.update(|state| {
            if !matches!(state.phase, Phase::Ended(_)) {
                // The back end panicked.
                state.phase = Phase::Ended(None);
            }
            state.subscribers.clear();
            state.gone = true;
        });
    }
}

/// Frames or sound of an open source. The source is closed when the last stream of it is dropped.
pub struct Stream<T> {
    items: Receiver<T>,
    ended: Ending,
    subscription: Subscription,
}

/// Says why a source ended, once it has. `None` before, and if the back end does not know.
pub type Ending = Box<dyn Fn() -> Option<MediaError> + Send>;

/// Keeps a source open; the other half of a [`Stream`].
pub struct Subscription {
    leave: Option<Box<dyn FnOnce() + Send>>,
}

impl<T> Stream<T> {
    /// The items. A slow reader loses the oldest. Disconnects when the source ends.
    pub fn items(&self) -> &Receiver<T> {
        &self.items
    }

    /// The items, why they ended when they have, and what keeps the source open, for code that wants
    /// them apart.
    pub fn into_parts(self) -> (Receiver<T>, Ending, Subscription) {
        (self.items, self.ended, self.subscription)
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(leave) = self.leave.take() {
            leave();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    const PATIENCE: Duration = Duration::from_secs(5);

    #[derive(Default)]
    struct Device {
        open: Arc<AtomicUsize>,
        opened: Arc<AtomicUsize>,
    }

    struct Closing(Arc<AtomicUsize>);

    impl Drop for Closing {
        fn drop(&mut self) {
            std::thread::sleep(Duration::from_millis(20));
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    impl Device {
        fn open(
            &self,
            items: Receiver<u32>,
        ) -> impl Fn() -> Result<Opened<u32>, MediaError> + Send + 'static {
            let (open, opened) = (self.open.clone(), self.opened.clone());
            move || {
                assert_eq!(open.fetch_add(1, Ordering::SeqCst), 0, "opened twice");
                opened.fetch_add(1, Ordering::SeqCst);
                Ok(Opened {
                    items: items.clone(),
                    error: Box::new(|| Some(MediaError::Failed("unplugged".into()))),
                    _guard: Box::new(Closing(open.clone())),
                })
            }
        }
    }

    fn settle(hub: &Hub<&'static str, u32>) {
        let until = Instant::now() + PATIENCE;
        while hub.len() > 0 {
            assert!(Instant::now() < until, "the source stayed open");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn a_source_is_opened_once_and_closed_after_the_last() {
        let hub = Hub::new(4, true);
        let device = Device::default();
        let (send, items) = flume::unbounded();
        let first = hub.subscribe("cam", device.open(items.clone())).unwrap();
        send.send(1).unwrap();
        assert_eq!(first.items().recv_timeout(PATIENCE), Ok(1));
        // Nothing new comes, but the second one sees what is on now.
        let second = hub.subscribe("cam", device.open(items.clone())).unwrap();
        assert_eq!(second.items().recv_timeout(PATIENCE), Ok(1));
        drop(first);
        send.send(2).unwrap();
        assert_eq!(second.items().recv_timeout(PATIENCE), Ok(2));
        assert_eq!(device.opened.load(Ordering::SeqCst), 1);
        // Wanted again while it may be closing. The device says whether it was opened twice.
        for _ in 0..20 {
            drop(hub.subscribe("cam", device.open(items.clone())).unwrap());
        }
        drop(second);
        for _ in 0..5 {
            drop(hub.subscribe("cam", device.open(items.clone())).unwrap());
        }
        settle(&hub);
        let opened = device.opened.load(Ordering::SeqCst);
        drop(hub.subscribe("cam", device.open(items)).unwrap());
        assert_eq!(device.opened.load(Ordering::SeqCst), opened + 1);
        settle(&hub);
        assert_eq!(device.open.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_source_is_opened_anew_without_a_break() {
        let hub = Hub::new(4, true);
        let device = Device::default();
        let (send, items) = flume::unbounded();
        let stream = hub.subscribe("cam", device.open(items)).unwrap();
        hub.renew(|key| *key == "other");
        hub.renew(|key| *key == "cam");
        let until = Instant::now() + PATIENCE;
        while device.opened.load(Ordering::SeqCst) < 2 {
            assert!(Instant::now() < until, "it was not opened anew");
            std::thread::sleep(Duration::from_millis(2));
        }
        send.send(1).unwrap();
        assert_eq!(stream.items().recv_timeout(PATIENCE), Ok(1));
        drop(stream);
        settle(&hub);
        assert_eq!(device.opened.load(Ordering::SeqCst), 2);
        assert_eq!(device.open.load(Ordering::SeqCst), 0);
    }

    /// Both are there when the pump looks, and it may take either first.
    #[test]
    fn a_source_that_has_ended_is_not_opened_anew() {
        for _ in 0..50 {
            let hub = Hub::new(4, true);
            let device = Device::default();
            let (send, items) = flume::bounded(0);
            let stream = hub.subscribe("cam", device.open(items)).unwrap();
            {
                // The pump stands still at this lock while both happen.
                let feeds = lock(&hub.feeds);
                let feed = feeds.get("cam").unwrap().clone();
                feed.wake.send(()).unwrap();
                let until = Instant::now() + PATIENCE;
                while !feed.wake.is_empty() {
                    assert!(Instant::now() < until, "the pump does not look");
                    std::thread::yield_now();
                }
                lock(&feed.state).renew = true;
                feed.wake.send(()).unwrap();
                drop(send);
            }
            assert_eq!(
                stream.items().recv_timeout(PATIENCE),
                Err(flume::RecvTimeoutError::Disconnected)
            );
            let (_, why, _) = stream.into_parts();
            assert_eq!(why(), Some(MediaError::Failed("unplugged".into())));
            settle(&hub);
            assert_eq!(device.opened.load(Ordering::SeqCst), 1);
        }
    }

    #[test]
    fn failures_reach_everybody() {
        let hub: Hub<&str, u32> = Hub::new(4, false);
        let failed = hub.subscribe("cam", || Err(MediaError::Failed("busy".into())));
        assert_eq!(failed.err(), Some(MediaError::Failed("busy".into())));
        settle(&hub);

        let device = Device::default();
        let (send, items) = flume::unbounded();
        let stream = hub.subscribe("cam", device.open(items)).unwrap();
        drop(send);
        assert_eq!(
            stream.items().recv_timeout(PATIENCE),
            Err(flume::RecvTimeoutError::Disconnected)
        );
        let (_, why, _) = stream.into_parts();
        assert_eq!(why(), Some(MediaError::Failed("unplugged".into())));
        settle(&hub);
        let panicked = hub.subscribe("cam", || panic!("on purpose"));
        assert!(panicked.is_err());
        settle(&hub);
    }
}
