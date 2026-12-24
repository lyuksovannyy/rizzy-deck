//! The host API for extensions written in Rust: thin wrappers over `nsh_core::host_call`.
//!
//! Everything here runs in an extension's engine, not in the app.

use nsh_core::host_channel::HostError;
use nsh_core::prelude::*;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use super::{API_VERSION, ApiError, ErrorCode, PaletteRow, event};
use crate::capability::HOST_FUNCTION;
use crate::extension::LaunchParams;
use crate::host::SurfaceKind;

/// Calls `method` and returns its result.
pub async fn call(method: &str, params: Value) -> Result<Value, ApiError> {
    let request = json!({ "v": API_VERSION, "method": method, "params": params });
    let answer = host_call(HOST_FUNCTION, request)
        .await
        .map_err(|error: HostError| ApiError::new(ErrorCode::Unavailable, error.to_string()))?;
    read_answer(answer)
}

fn read_answer(mut answer: Value) -> Result<Value, ApiError> {
    if let Some(error) = answer.get_mut("error") {
        return Err(serde_json::from_value(error.take()).unwrap_or_else(|e| {
            ApiError::new(ErrorCode::Failed, format!("unreadable error: {e}"))
        }));
    }
    Ok(answer
        .get_mut("result")
        .map(Value::take)
        .unwrap_or_default())
}

/// Runs `call` and logs its error.
pub fn detach(call: impl Future<Output = Result<Value, ApiError>> + 'static) {
    spawn(async move {
        if let Err(error) = call.await {
            log::warn!("host API: {error}");
        }
    });
}

/// Invokes a command: the extension's own or one its capabilities name.
pub async fn invoke(command: &str, args: Value) -> Result<(), ApiError> {
    call("commands.invoke", json!({ "id": command, "args": args }))
        .await
        .map(drop)
}

/// Sets one of the extension's settings.
pub async fn set_setting(key: &str, value: Value) -> Result<(), ApiError> {
    call("settings.set", json!({ "key": key, "value": value }))
        .await
        .map(drop)
}

/// Shows a notification.
pub async fn notify(title: &str, body: &str) -> Result<(), ApiError> {
    call(
        "notifications.show",
        json!({ "title": title, "body": body }),
    )
    .await
    .map(drop)
}

/// Opens a URL in the browser or the mail app.
pub async fn open_url(url: &str) -> Result<(), ApiError> {
    call("url.open", json!({ "url": url })).await.map(drop)
}

/// Where this instance runs, from `host.params`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Surface {
    /// A page, a panel or the background.
    pub kind: SurfaceKind,
    /// The page's or panel's id; empty in the background.
    pub id: String,
    /// What it was opened with.
    #[serde(default)]
    pub params: Value,
}

/// Where this instance runs. The background when the app gave no parameters.
pub fn surface() -> Surface {
    param("surface").unwrap_or(Surface {
        kind: SurfaceKind::Background,
        id: String::new(),
        params: Value::Null,
    })
}

/// The extension's settings as they were when this instance started.
pub fn settings() -> Map<String, Value> {
    param("settings").unwrap_or_default()
}

fn param<T: DeserializeOwned>(name: &str) -> Option<T> {
    serde_json::from_value(
        nsh_core::element::engine_context::<LaunchParams>()?
            .0
            .get(name)?
            .clone(),
    )
    .ok()
}

/// Calls `listener` with the settings whenever one changes, while the calling component lives.
pub fn on_settings(listener: impl Fn(&Map<String, Value>) + 'static) {
    on_host_event(event::SETTINGS, move |data| {
        if let Some(settings) = data.as_object() {
            listener(settings);
        }
    });
}

/// Answers palette queries with what `rows` makes of the text, while the calling component lives.
/// Call it in the background instance.
pub fn on_palette_query(rows: impl Fn(&str) -> Vec<PaletteRow> + 'static) {
    on_host_event(event::PALETTE_QUERY, move |data| {
        let rows = rows(data["text"].as_str().unwrap_or_default());
        detach(call(
            "palette.respond",
            json!({ "query": data["query"], "rows": rows }),
        ));
    });
}
