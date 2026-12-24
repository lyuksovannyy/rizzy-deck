//! Back-end channels into GPUI.
//!
//! Back ends run on their own threads and report through `flume` receivers. These functions await a
//! receiver on GPUI's executor, so a message wakes the main thread when it arrives and nothing
//! polls.

use deck_core::flume::Receiver;
use gpui_kit::{App, Context, Task};

/// Calls `handler` on the entity for every message of `receiver`, on the main thread and in order.
///
/// Runs until the sender or the entity is gone, or the returned task is dropped: keep it in the
/// entity, or `detach` it to tie it to the entity's life alone.
///
/// Messages that queued up while the main thread was busy arrive together in one `Vec`, so a
/// handler that only needs the latest state (a meter, a "something changed" event) can do its work
/// once for all of them.
#[must_use = "dropping the task ends the delivery"]
pub fn deliver<E: 'static, M: 'static>(
    receiver: Receiver<M>,
    cx: &Context<E>,
    handler: impl Fn(&mut E, Vec<M>, &mut Context<E>) + 'static,
) -> Task<()> {
    cx.spawn(async move |entity, cx| {
        while let Some(batch) = next_batch(&receiver).await {
            if entity
                .update(cx, |entity, cx| handler(entity, batch, cx))
                .is_err()
            {
                break;
            }
        }
    })
}

/// Like [`deliver`], for a receiver that belongs to the application instead of an entity.
#[must_use = "dropping the task ends the delivery"]
pub fn deliver_to_app<M: 'static>(
    receiver: Receiver<M>,
    cx: &App,
    handler: impl Fn(Vec<M>, &mut App) + 'static,
) -> Task<()> {
    cx.spawn(async move |cx| {
        while let Some(batch) = next_batch(&receiver).await {
            cx.update(|cx| handler(batch, cx));
        }
    })
}

/// The next message and everything queued behind it; `None` once the channel is closed.
async fn next_batch<M>(receiver: &Receiver<M>) -> Option<Vec<M>> {
    let first = receiver.recv_async().await.ok()?;
    let mut batch = vec![first];
    // Bounded, so that a sender faster than the UI cannot hold this loop forever.
    batch.extend(receiver.try_iter().take(receiver.len()));
    Some(batch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{AppContext as _, TestAppContext};

    #[derive(Default)]
    struct Log {
        messages: Vec<u32>,
        batches: usize,
    }

    #[gpui_kit::test]
    fn delivers_in_order_and_batches_what_queued_up(cx: &mut TestAppContext) {
        let (tx, rx) = deck_core::flume::unbounded();
        let log = cx.new(|cx| {
            deliver(rx, cx, |log: &mut Log, batch, _| {
                log.messages.extend(batch);
                log.batches += 1;
            })
            .detach();
            Log::default()
        });
        for n in 0..5 {
            tx.send(n).unwrap();
        }
        cx.run_until_parked();
        log.read_with(cx, |log, _| {
            assert_eq!(log.messages, [0, 1, 2, 3, 4]);
            assert_eq!(log.batches, 1);
        });

        tx.send(5).unwrap();
        cx.run_until_parked();
        log.read_with(cx, |log, _| assert_eq!(log.messages.last(), Some(&5)));
    }

    #[gpui_kit::test]
    fn ends_with_the_entity(cx: &mut TestAppContext) {
        let (tx, rx) = deck_core::flume::unbounded::<u32>();
        let log = cx.new(|cx| {
            deliver(rx, cx, |log: &mut Log, batch, _| log.messages.extend(batch)).detach();
            Log::default()
        });
        drop(log);
        cx.run_until_parked();
        let _ = tx.send(1);
        cx.run_until_parked();
        assert!(tx.is_disconnected());
    }
}
