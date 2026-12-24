//! A running answer: the event stream, cancellation, and the worker thread behind it.

use crate::{AiError, ChatEvent, Completion, ToolActivity, Usage};
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::Duration;

type Hook = Box<dyn FnOnce() + Send>;

/// Tells a worker to stop, and wakes it from a blocking call.
#[derive(Clone, Default)]
pub(crate) struct CancelToken(Arc<Mutex<CancelState>>);

#[derive(Default)]
struct CancelState {
    cancelled: bool,
    hooks: Vec<Hook>,
}

impl CancelToken {
    pub(crate) fn is_cancelled(&self) -> bool {
        self.0.lock().cancelled
    }

    /// Run `hook` on cancellation, or right away if that already happened.
    pub(crate) fn on_cancel(&self, hook: impl FnOnce() + Send + 'static) {
        let mut state = self.0.lock();
        if state.cancelled {
            drop(state);
            hook();
        } else {
            state.hooks.push(Box::new(hook));
        }
    }

    fn cancel(&self) {
        let hooks = {
            let mut state = self.0.lock();
            state.cancelled = true;
            std::mem::take(&mut state.hooks)
        };
        for hook in hooks {
            hook();
        }
    }

    /// Drop the hooks, and with them the sockets and process handles they hold.
    fn clear(&self) {
        let hooks = std::mem::take(&mut self.0.lock().hooks);
        drop(hooks);
    }
}

/// The sending half. Nothing is sent after the final event.
#[derive(Clone)]
pub(crate) struct EventSink {
    // `None` once the final event is out, so that the receiver sees the channel close.
    sender: Arc<Mutex<Option<flume::Sender<ChatEvent>>>>,
    cancel: CancelToken,
    /// Whether the user wants to see the reasoning. Some backends send it regardless.
    show_thinking: bool,
}

impl EventSink {
    pub(crate) fn send(&self, event: ChatEvent) {
        if !self.show_thinking && matches!(event, ChatEvent::ThinkingDelta(_)) {
            return;
        }
        let empty =
            matches!(&event, ChatEvent::TextDelta(t) | ChatEvent::ThinkingDelta(t) if t.is_empty());
        if empty {
            return;
        }
        let sent = match &*self.sender.lock() {
            Some(sender) => sender.send(event).is_ok(),
            None => true,
        };
        if !sent {
            // Nobody is listening any more.
            self.cancel.cancel();
        }
    }

    pub(crate) fn send_all(&self, events: impl IntoIterator<Item = ChatEvent>) {
        for event in events {
            self.send(event);
        }
    }

    fn finish(&self, result: Result<Completion, AiError>) {
        if let Some(sender) = self.sender.lock().take() {
            let event = match result {
                Ok(completion) => ChatEvent::Done(completion),
                Err(error) => ChatEvent::Error(error),
            };
            // The receiver may be gone, which is fine.
            let _ = sender.send(event);
        }
    }
}

/// Cancels one answer. Cheap to clone and usable from any thread.
#[derive(Clone)]
pub struct Canceller {
    sink: EventSink,
    /// Nothing is ever sent. The channel closes when the worker is done.
    worker: flume::Receiver<()>,
}

impl Canceller {
    /// See [`ChatHandle::cancel`].
    pub fn cancel(&self) {
        self.sink.finish(Err(AiError::Cancelled));
        self.sink.cancel.cancel();
    }

    /// See [`ChatHandle::wait_stopped`].
    pub fn wait_stopped(&self, limit: Duration) -> bool {
        matches!(
            self.worker.recv_timeout(limit),
            Err(flume::RecvTimeoutError::Disconnected)
        )
    }
}

/// An answer being written.
///
/// Dropping the handle cancels the request, so keep it for as long as the answer matters, also when
/// reading from a clone of [`events`](Self::events).
#[must_use = "dropping the handle cancels the request"]
pub struct ChatHandle {
    events: flume::Receiver<ChatEvent>,
    canceller: Canceller,
}

impl std::fmt::Debug for ChatHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatHandle")
            .field("finished", &self.is_finished())
            .finish_non_exhaustive()
    }
}

/// A whole answer, as collected by [`ChatHandle::wait`].
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    /// The answer.
    pub text: String,
    /// The reasoning, if the backend shows it.
    pub thinking: String,
    /// The tool calls of a harness.
    pub tools: Vec<ToolActivity>,
    /// The last usage report.
    pub usage: Option<Usage>,
    /// How it ended.
    pub completion: Completion,
}

impl ChatHandle {
    /// Run `work` on its own thread. What it returns becomes the final event.
    pub(crate) fn spawn(
        name: &str,
        show_thinking: bool,
        work: impl FnOnce(&EventSink, &CancelToken) -> Result<Completion, AiError> + Send + 'static,
    ) -> Result<Self, AiError> {
        // Unbounded, so that neither `cancel` nor the worker ever waits for the reader. An answer is
        // at most a few megabytes of text.
        let (sender, events) = flume::unbounded();
        let cancel = CancelToken::default();
        let sink = EventSink {
            sender: Arc::new(Mutex::new(Some(sender))),
            cancel: cancel.clone(),
            show_thinking,
        };
        let (alive, worker) = flume::bounded(0);
        let canceller = Canceller {
            sink: sink.clone(),
            worker,
        };

        /// Ends the stream even if the worker panics. The sender goes last, which tells
        /// `wait_stopped` that nothing is left.
        struct Finisher(EventSink, #[allow(dead_code)] flume::Sender<()>);
        impl Drop for Finisher {
            fn drop(&mut self) {
                let stopped = AiError::Protocol("the worker stopped unexpectedly".to_owned());
                self.0.finish(Err(stopped));
                self.0.cancel.clear();
            }
        }

        std::thread::Builder::new()
            .name(format!("ai-{name}"))
            .spawn(move || {
                let finisher = Finisher(sink, alive);
                let result = work(&finisher.0, &cancel);
                // A cancelled read fails in all sorts of ways; the reason is the cancellation.
                let result = if cancel.is_cancelled() {
                    Err(AiError::Cancelled)
                } else {
                    result
                };
                finisher.0.finish(result);
            })
            .map_err(|error| AiError::Local(format!("cannot start a thread: {error}")))?;
        Ok(Self { events, canceller })
    }

    /// The events. The channel closes after the final one.
    pub fn events(&self) -> &flume::Receiver<ChatEvent> {
        &self.events
    }

    /// Stop now.
    ///
    /// Returns at once. Unless the answer had already ended, the next final event is
    /// [`AiError::Cancelled`], and nothing follows it. In the background the connection is shut down,
    /// or the harness and everything it started is killed; [`wait_stopped`](Self::wait_stopped) waits
    /// for that.
    pub fn cancel(&self) {
        self.canceller.cancel();
    }

    /// A handle that only cancels, for another thread or a button.
    pub fn canceller(&self) -> Canceller {
        self.canceller.clone()
    }

    /// Block until nothing of the request is left: the connection is closed, the harness has ended or
    /// was killed, and the worker thread is done. Returns false if that takes longer than `limit`.
    ///
    /// Call it after [`cancel`](Self::cancel) before the application exits. A harness gets half a
    /// second to stop by itself, and nobody would kill it if the process ended before that.
    pub fn wait_stopped(&self, limit: Duration) -> bool {
        self.canceller.wait_stopped(limit)
    }

    /// Whether the final event was sent. It may still be waiting in the channel.
    pub fn is_finished(&self) -> bool {
        self.canceller.sink.sender.lock().is_none()
    }

    /// Block until the end and collect the answer.
    pub fn wait(self) -> Result<Reply, AiError> {
        let mut text = String::new();
        let mut thinking = String::new();
        let mut tools = Vec::new();
        let mut usage = None;
        for event in self.events.iter() {
            match event {
                ChatEvent::TextDelta(delta) => text.push_str(&delta),
                ChatEvent::ThinkingDelta(delta) => thinking.push_str(&delta),
                ChatEvent::ToolActivity(tool) => tools.push(tool),
                ChatEvent::Usage(report) => usage = Some(report),
                ChatEvent::Error(error) => return Err(error),
                ChatEvent::Done(completion) => {
                    return Ok(Reply {
                        text,
                        thinking,
                        tools,
                        usage,
                        completion,
                    });
                }
            }
        }
        // Only possible if a clone of the receiver took the final event.
        Err(AiError::Protocol(
            "the end of the answer was read elsewhere".to_owned(),
        ))
    }
}

impl Drop for ChatHandle {
    fn drop(&mut self) {
        if !self.is_finished() {
            self.cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StopReason;

    fn done() -> Completion {
        Completion {
            stop: StopReason::EndTurn,
            model: None,
        }
    }

    #[test]
    fn collects_an_answer() {
        let chat = ChatHandle::spawn("test", true, |sink, _| {
            sink.send(ChatEvent::TextDelta("a".into()));
            sink.send(ChatEvent::TextDelta(String::new()));
            sink.send(ChatEvent::ThinkingDelta("t".into()));
            sink.send(ChatEvent::TextDelta("b".into()));
            Ok(done())
        })
        .unwrap();
        let reply = chat.wait().unwrap();
        assert_eq!((reply.text.as_str(), reply.thinking.as_str()), ("ab", "t"));
    }

    #[test]
    fn thinking_can_be_hidden() {
        let chat = ChatHandle::spawn("test", false, |sink, _| {
            sink.send(ChatEvent::ThinkingDelta("t".into()));
            sink.send(ChatEvent::TextDelta("a".into()));
            Ok(done())
        })
        .unwrap();
        let reply = chat.wait().unwrap();
        assert_eq!((reply.text.as_str(), reply.thinking.as_str()), ("a", ""));
    }

    #[test]
    fn waits_for_the_worker_and_not_just_the_event() {
        let (go, wait) = flume::bounded::<()>(0);
        let chat = ChatHandle::spawn("test", true, move |_, _| {
            let _ = wait.recv();
            Ok(done())
        })
        .unwrap();
        chat.cancel();
        assert!(chat.is_finished());
        assert!(!chat.wait_stopped(Duration::from_millis(50)));
        drop(go);
        assert!(chat.wait_stopped(Duration::from_secs(5)));
    }

    #[test]
    fn nothing_follows_cancelled() {
        let (go, wait) = flume::bounded::<()>(0);
        let chat = ChatHandle::spawn("test", true, move |sink, cancel| {
            cancel.on_cancel(move || drop(go));
            let _ = wait.recv();
            sink.send(ChatEvent::TextDelta("late".into()));
            Ok(done())
        })
        .unwrap();
        chat.cancel();
        chat.cancel();
        let events: Vec<_> = chat.events().iter().collect();
        assert_eq!(events, [ChatEvent::Error(AiError::Cancelled)]);
    }

    #[test]
    fn dropping_the_handle_cancels() {
        let (stopped, wait) = flume::bounded(1);
        let chat = ChatHandle::spawn("test", true, move |_, cancel| {
            cancel.on_cancel(move || stopped.send(()).unwrap());
            Ok(done())
        })
        .unwrap();
        // Either the worker was cancelled, or it ended first and dropped its hooks.
        drop(chat);
        assert!(!matches!(
            wait.recv_timeout(Duration::from_secs(5)),
            Err(flume::RecvTimeoutError::Timeout)
        ));
    }

    #[test]
    fn a_panic_ends_the_stream() {
        let chat = ChatHandle::spawn("test", true, |_, _| panic!("on purpose")).unwrap();
        assert!(matches!(chat.wait(), Err(AiError::Protocol(_))));
    }
}
