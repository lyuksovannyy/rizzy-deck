//! What extensions can ask of the app, and what the app tells them.
//!
//! It runs over Native Shell's host channel (`nsh/host`). There is one host function, `deck`,
//! which takes and answers an envelope:
//!
//! ```json
//! { "v": 1, "method": "settings.get", "params": { "key": "uppercase" } }
//! { "v": 1, "result": false }
//! { "v": 1, "error": { "code": "denied", "message": "..." } }
//! ```
//!
//! | Method | Parameters | Capability |
//! |---|---|---|
//! | `host.info` | | |
//! | `commands.list` | | lists only what may be invoked |
//! | `commands.invoke` | `id`, `args`? | `commands`, or its own command |
//! | `settings.all` | | |
//! | `settings.get` | `key` | |
//! | `settings.set` | `key`, `value` | |
//! | `settings.reset` | `key` | |
//! | `notifications.show` | `title`, `body`? | `notifications` |
//! | `url.open` | `url` | `open_url` |
//! | `palette.respond` | `query` (its number), `rows` | `palette` |
//!
//! Notifications and links are limited to 5 each in 10 seconds, and so are the pages and panels an
//! extension's commands open, to 20: past that a call fails with `rate_limited` (a command with
//! `failed`). An uncaught error in the background is reported to the app, and an instance with more
//! than 20 in 10 seconds is stopped; it starts again with the next event, 5 seconds later at the
//! earliest.
//!
//! The app's events are in [`event`]. `host.params` holds, from the start, `api`, `surface`
//! (`kind`, `id`, `params`), `extension`, `settings` and `theme`.
//!
//! In TSX that is
//! `await host.call("deck", { v: 1, method: "settings.all" })` and
//! `host.on("deck.theme", listener)`, both from `nsh/host`; the `Deck` object of `deck/ui` wraps
//! them. In Rust use [`client`].

pub mod client;
mod dispatch;

use std::sync::Arc;

use nsh_engine::HostChannel;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::capability::HOST_FUNCTION;
use crate::manifest::RowAction;

pub use dispatch::Dispatcher;

/// The version of the protocol.
pub const API_VERSION: u32 = 1;

/// The events the app sends to extensions.
pub mod event {
    /// One of the extension's commands was invoked: `{ "id", "args" }`. To the background instance.
    pub const COMMAND: &str = "deck.command";
    /// The palette's text changed: `{ "query", "text" }`; answer with `palette.respond`. To the
    /// background instance.
    pub const PALETTE_QUERY: &str = "deck.palette.query";
    /// A row with an `event` action was chosen: `{ "id", "data" }`. To the background instance.
    pub const PALETTE_SELECT: &str = "deck.palette.select";
    /// A setting changed: every setting. To all instances.
    pub const SETTINGS: &str = "deck.settings";
    /// The app's look changed: `{ "dark", "reduce_motion", "tokens" }`. To all instances.
    pub const THEME: &str = "deck.theme";
}

/// Why a call failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// The manifest's capabilities do not cover it.
    Denied,
    /// The request, its parameters or a value is not what it must be.
    Invalid,
    /// There is no such method, command or setting.
    NotFound,
    /// The request is of another version of the protocol.
    Version,
    /// Too many calls in a short time.
    RateLimited,
    /// The app cannot do it now: nothing shows notifications, or the extension is being unloaded.
    Unavailable,
    /// It was tried and failed.
    Failed,
}

/// An error of a call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{message}")]
pub struct ApiError {
    /// What kind of error.
    pub code: ErrorCode,
    /// A sentence for the extension's developer.
    pub message: String,
}

impl ApiError {
    pub(crate) fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

/// A row an extension adds to the palette.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PaletteRow {
    /// Its id, which a `deck.palette.select` event names.
    pub id: String,
    /// The row's text.
    pub title: String,
    /// The text after it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub subtitle: String,
    /// An icon name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// What choosing it does. By default the extension gets a `deck.palette.select` event.
    #[serde(default = "event_action")]
    pub action: RowAction,
}

fn event_action() -> RowAction {
    RowAction::Event { data: Value::Null }
}

/// Answers one call, from any thread.
pub type Reply = Box<dyn FnOnce(Value) + Send>;
/// Takes the calls of an instance; it must not block.
pub type Handler = Arc<dyn Fn(Value, Reply) + Send + Sync>;

/// The connection to one running instance of an extension: Native Shell's [`HostChannel`], or a
/// fake in tests.
pub trait Channel: Send + Sync {
    /// Gives calls of the host function to `handler`.
    fn serve(&self, handler: Handler);
    /// Sends an event.
    fn send(&self, event: &str, data: Value);
    /// Sets what the instance finds in `host.params` when it starts.
    fn set_params(&self, params: Map<String, Value>);
}

impl Channel for HostChannel {
    fn serve(&self, handler: Handler) {
        let calls = handler.clone();
        self.handle(HOST_FUNCTION, move |mut call| {
            let request = call.take_data();
            calls(request, Box::new(move |answer| call.resolve(answer)));
        });
        // `openUrl` of `nsh/device` takes the same way as `url.open`: checked and shown to the app
        // instead of going to the system behind its back.
        self.handle_open_url(move |request| {
            let call = json!({
                "v": API_VERSION,
                "method": "url.open",
                "params": { "url": request.url() },
            });
            handler(
                call,
                Box::new(move |answer| {
                    if let Some(error) = answer.get("error") {
                        log::warn!("openUrl refused: {error}");
                    }
                    // Even when refused: declining would let the system open it.
                    request.handled();
                }),
            );
        });
    }

    fn send(&self, event: &str, data: Value) {
        if let Err(error) = HostChannel::send(self, event, data) {
            log::error!("event {event}: {error}");
        }
    }

    fn set_params(&self, params: Map<String, Value>) {
        HostChannel::set_params(self, params);
    }
}
