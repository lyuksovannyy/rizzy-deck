//! Broadcast to many receivers without ever blocking the sender.
//!
//! [`Bus`] gives every subscriber its own bounded queue and drops the *newest* message for a
//! subscriber that is full: right for events. [`lossy_channel`] is one queue that drops the
//! *oldest* message: right for live media, where a late frame is worthless.

use flume::{Receiver, Sender, TrySendError};
use parking_lot::Mutex;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// A broadcast channel. Clones share the same subscribers.
///
/// A subscriber leaves by dropping its receiver.
pub struct Bus<T> {
    inner: Arc<Inner<T>>,
}

struct Inner<T> {
    subscribers: Mutex<Vec<Sender<T>>>,
    capacity: usize,
    dropped: AtomicU64,
}

impl<T: Clone + Send> Bus<T> {
    /// The queue length of subscribers of a bus made with [`Bus::new`].
    pub const DEFAULT_CAPACITY: usize = 256;

    /// A bus whose subscribers can each fall [`Self::DEFAULT_CAPACITY`] messages behind.
    pub fn new() -> Self {
        Self::with_capacity(Self::DEFAULT_CAPACITY)
    }

    /// A bus whose subscribers can each fall `capacity` messages behind (at least one).
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            inner: Arc::new(Inner {
                subscribers: Mutex::new(Vec::new()),
                capacity: capacity.max(1),
                dropped: AtomicU64::new(0),
            }),
        }
    }

    /// Receives every message published from now on.
    pub fn subscribe(&self) -> Receiver<T> {
        self.subscribe_with_capacity(self.inner.capacity)
    }

    /// Like [`Self::subscribe`], with a queue length of its own (at least one).
    pub fn subscribe_with_capacity(&self, capacity: usize) -> Receiver<T> {
        let (tx, rx) = flume::bounded(capacity.max(1));
        self.inner.subscribers.lock().push(tx);
        rx
    }

    /// Sends `message` to every subscriber that has room and returns how many got it.
    ///
    /// Never waits for a receiver. A subscriber whose queue is full misses this message, which
    /// [`Self::dropped`] counts.
    pub fn publish(&self, message: T) -> usize {
        let mut delivered = 0;
        self.inner
            .subscribers
            .lock()
            .retain(|tx| match tx.try_send(message.clone()) {
                Ok(()) => {
                    delivered += 1;
                    true
                }
                Err(TrySendError::Full(_)) => {
                    self.inner.dropped.fetch_add(1, Ordering::Relaxed);
                    true
                }
                Err(TrySendError::Disconnected(_)) => false,
            });
        delivered
    }

    /// How many receivers are still alive.
    pub fn subscriber_count(&self) -> usize {
        let mut subscribers = self.inner.subscribers.lock();
        subscribers.retain(|tx| !tx.is_disconnected());
        subscribers.len()
    }

    /// How many messages were not delivered because a subscriber was full, over all subscribers.
    pub fn dropped(&self) -> u64 {
        self.inner.dropped.load(Ordering::Relaxed)
    }
}

impl<T: Clone + Send> Default for Bus<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Clone for Bus<T> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

impl<T> fmt::Debug for Bus<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Bus")
            .field("capacity", &self.inner.capacity)
            .field("dropped", &self.inner.dropped)
            .finish_non_exhaustive()
    }
}

/// Every receiver of a [`LossySender`] is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the receiving side is closed")]
pub struct Closed;

/// The sending half of [`lossy_channel`].
pub struct LossySender<T> {
    tx: Sender<T>,
    // Kept to take the oldest message out when the queue is full. Shared by every clone, so that
    // exactly one receiver of the channel is ours.
    evict: Arc<Receiver<T>>,
}

/// A bounded channel that makes room by discarding its oldest message, so the sender never waits
/// and the receiver always gets the most recent `capacity` messages (at least one).
pub fn lossy_channel<T>(capacity: usize) -> (LossySender<T>, Receiver<T>) {
    let (tx, rx) = flume::bounded(capacity.max(1));
    let evict = Arc::new(rx.clone());
    (LossySender { tx, evict }, rx)
}

impl<T> LossySender<T> {
    /// Queues `message` and returns how many older ones were discarded for it.
    pub fn send(&self, mut message: T) -> Result<usize, Closed> {
        let mut discarded = 0;
        loop {
            if self.is_closed() {
                return Err(Closed);
            }
            match self.tx.try_send(message) {
                Ok(()) => return Ok(discarded),
                Err(TrySendError::Full(back)) => {
                    message = back;
                    discarded += usize::from(self.evict.try_recv().is_ok());
                }
                Err(TrySendError::Disconnected(_)) => return Err(Closed),
            }
        }
    }

    /// Whether every receiver has been dropped, so producing more is pointless.
    pub fn is_closed(&self) -> bool {
        self.tx.receiver_count() <= 1
    }
}

impl<T> Clone for LossySender<T> {
    fn clone(&self) -> Self {
        Self {
            tx: self.tx.clone(),
            evict: self.evict.clone(),
        }
    }
}

impl<T> fmt::Debug for LossySender<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LossySender")
            .field("queued", &self.tx.len())
            .field("capacity", &self.tx.capacity())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everyone_gets_every_message_in_order() {
        let bus = Bus::new();
        assert_eq!(bus.publish(0), 0);
        let (a, b) = (bus.subscribe(), bus.clone().subscribe());
        assert_eq!(bus.publish(1), 2);
        assert_eq!(bus.publish(2), 2);
        assert_eq!(a.drain().collect::<Vec<_>>(), [1, 2]);
        assert_eq!(b.drain().collect::<Vec<_>>(), [1, 2]);
    }

    #[test]
    fn a_full_subscriber_misses_messages_and_the_others_do_not() {
        let bus = Bus::with_capacity(2);
        let slow = bus.subscribe();
        let fast = bus.subscribe_with_capacity(10);
        for i in 0..5 {
            bus.publish(i);
        }
        assert_eq!(bus.dropped(), 3);
        assert_eq!(slow.drain().collect::<Vec<_>>(), [0, 1]);
        assert_eq!(fast.drain().count(), 5);
        assert_eq!(bus.publish(9), 2, "a slow subscriber recovers");
    }

    #[test]
    fn dropped_receivers_are_forgotten_and_not_counted_as_drops() {
        let bus = Bus::new();
        let (a, b) = (bus.subscribe(), bus.subscribe());
        drop(a);
        assert_eq!(bus.subscriber_count(), 1);
        drop(b);
        assert_eq!(bus.publish(()), 0);
        assert_eq!(bus.inner.subscribers.lock().len(), 0);
        assert_eq!(bus.dropped(), 0);
    }

    #[test]
    fn receivers_disconnect_when_the_bus_goes_away() {
        let bus = Bus::<u8>::new();
        let rx = bus.subscribe();
        let other = bus.clone();
        drop(bus);
        assert!(!rx.is_disconnected());
        drop(other);
        assert!(rx.recv().is_err());
    }

    #[test]
    fn concurrent_publishers_lose_nothing_that_is_not_counted() {
        let bus = Bus::with_capacity(1000);
        let rx = bus.subscribe();
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    for i in 0..500 {
                        bus.publish(i);
                    }
                });
            }
        });
        assert_eq!(rx.drain().count() as u64 + bus.dropped(), 2000);
    }

    #[test]
    fn a_lossy_channel_keeps_the_newest() {
        let (tx, rx) = lossy_channel(2);
        assert_eq!(tx.send(1), Ok(0));
        assert_eq!(tx.send(2), Ok(0));
        assert_eq!(tx.send(3), Ok(1));
        assert_eq!(rx.drain().collect::<Vec<_>>(), [2, 3]);
        let (tx, rx) = lossy_channel(0);
        tx.send('a').unwrap();
        tx.send('b').unwrap();
        assert_eq!(rx.try_recv(), Ok('b'));
    }

    #[test]
    fn a_lossy_sender_notices_that_nobody_listens() {
        let (tx, rx) = lossy_channel(2);
        let tx2 = tx.clone();
        let rx2 = rx.clone();
        drop(rx);
        assert_eq!(tx2.send(1), Ok(0));
        drop(rx2);
        assert!(tx.is_closed());
        assert_eq!(tx.send(2), Err(Closed));
        assert_eq!(tx2.send(2), Err(Closed));
    }

    #[test]
    fn a_lossy_receiver_notices_the_last_sender_leaving() {
        let (tx, rx) = lossy_channel::<u8>(2);
        let tx2 = tx.clone();
        drop(tx);
        assert!(!rx.is_disconnected());
        drop(tx2);
        assert!(rx.recv().is_err());
    }
}
