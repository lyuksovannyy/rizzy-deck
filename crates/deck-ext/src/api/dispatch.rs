//! Answers the calls of an extension, each checked against its manifest.

use std::sync::{Arc, Weak};
use std::time::Instant;

use deck_core::command::{Command, CommandError, Invocation};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::{API_VERSION, ApiError, ErrorCode, PaletteRow, Reply};
use crate::error::ExtError;
use crate::extension::Extension;
use crate::host::HostEvent;
use crate::settings::SettingError;

const MAX_ROWS: usize = 20;
const MAX_ROW_TEXT: usize = 400;
const MAX_NOTICE_TEXT: usize = 1000;

/// Every method, for `host.info`.
const METHODS: [&str; 10] = [
    "host.info",
    "commands.list",
    "commands.invoke",
    "settings.all",
    "settings.get",
    "settings.set",
    "settings.reset",
    "notifications.show",
    "url.open",
    "palette.respond",
];

/// Takes the calls of one extension's instances.
#[derive(Clone)]
pub struct Dispatcher {
    extension: Weak<Extension>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    v: u32,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Invoke {
    id: String,
    #[serde(default)]
    args: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Key {
    key: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyValue {
    key: String,
    value: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Notice {
    title: String,
    #[serde(default)]
    body: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Url {
    url: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rows {
    query: u64,
    rows: Vec<PaletteRow>,
}

fn envelope(result: Result<Value, ApiError>) -> Value {
    match result {
        Ok(result) => json!({ "v": API_VERSION, "result": result }),
        Err(error) => json!({ "v": API_VERSION, "error": error }),
    }
}

fn denied(message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::Denied, message)
}

fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::Invalid, message)
}

fn parse<T: DeserializeOwned>(method: &str, params: &Value) -> Result<T, ApiError> {
    T::deserialize(params).map_err(|error| invalid(format!("{method}: {error}")))
}

impl From<SettingError> for ApiError {
    fn from(error: SettingError) -> Self {
        let code = match &error {
            SettingError::Unknown(_) => ErrorCode::NotFound,
            SettingError::Invalid { .. } => ErrorCode::Invalid,
            SettingError::Locked(_) => ErrorCode::Failed,
        };
        Self::new(code, error.to_string())
    }
}

impl From<ExtError> for ApiError {
    fn from(error: ExtError) -> Self {
        let code = match &error {
            ExtError::NobodyListens | ExtError::Busy | ExtError::Resting(_) => {
                ErrorCode::Unavailable
            }
            ExtError::RateLimited(_) => ErrorCode::RateLimited,
            _ => ErrorCode::Failed,
        };
        Self::new(code, error.to_string())
    }
}

impl Dispatcher {
    pub(crate) fn new(extension: &Arc<Extension>) -> Self {
        Self {
            extension: Arc::downgrade(extension),
        }
    }

    /// Answers one request envelope with one answer envelope. Never blocks on a command: its
    /// answer comes from another thread when it is done.
    pub fn dispatch(&self, request: &Value, reply: Reply) {
        let Some(extension) = self.extension.upgrade().filter(|e| !e.is_unloaded()) else {
            return reply(envelope(Err(ApiError::new(
                ErrorCode::Unavailable,
                "the extension is not enabled any more",
            ))));
        };
        // Of every request, the version is read first: another one may have other fields.
        let version = request.get("v").and_then(Value::as_u64);
        if version.is_some_and(|v| v != u64::from(API_VERSION)) {
            return reply(envelope(Err(ApiError::new(
                ErrorCode::Version,
                format!("this app speaks version {API_VERSION} of the host API"),
            ))));
        }
        let request = match Request::deserialize(request) {
            Ok(request) => request,
            Err(error) => return reply(envelope(Err(invalid(error.to_string())))),
        };
        debug_assert_eq!(request.v, API_VERSION);
        if request.method == "commands.invoke" {
            return invoke(&extension, &request.params, reply);
        }
        reply(envelope(answer(
            &extension,
            &request.method,
            &request.params,
        )));
    }
}

fn answer(extension: &Arc<Extension>, method: &str, params: &Value) -> Result<Value, ApiError> {
    let manifest = &extension.manifest;
    match method {
        "host.info" => Ok(json!({
            "api": API_VERSION,
            "app_version": env!("CARGO_PKG_VERSION"),
            "extension": { "id": manifest.id, "name": manifest.name, "version": manifest.version },
            "capabilities": manifest.capabilities,
            "methods": METHODS,
        })),
        "commands.list" => Ok(extension
            .shared
            .registry
            .list()
            .iter()
            .filter(|command| manifest.may_invoke(command.id.as_str()))
            .map(describe)
            .collect()),
        "settings.all" => Ok(Value::Object(extension.settings())),
        "settings.get" => {
            let Key { key } = parse(method, params)?;
            Ok(extension.setting(&key)?)
        }
        "settings.set" => {
            let KeyValue { key, value } = parse(method, params)?;
            extension.set_setting(&key, Some(value))?;
            Ok(Value::Null)
        }
        "settings.reset" => {
            let Key { key } = parse(method, params)?;
            extension.set_setting(&key, None)?;
            Ok(Value::Null)
        }
        "notifications.show" => {
            if !manifest.capabilities.notifications {
                return Err(denied("notifications need the notifications capability"));
            }
            let Notice { title, body } = parse(method, params)?;
            if title.trim().is_empty() {
                return Err(invalid("notifications.show: the title is empty"));
            }
            if title.chars().count() > MAX_NOTICE_TEXT || body.chars().count() > MAX_NOTICE_TEXT {
                return Err(invalid(format!(
                    "notifications.show: more than {MAX_NOTICE_TEXT} characters"
                )));
            }
            if !extension.notices.take(Instant::now()) {
                return Err(ApiError::new(
                    ErrorCode::RateLimited,
                    "too many notifications; wait a few seconds",
                ));
            }
            extension.publish(HostEvent::Notify {
                extension: manifest.id.clone(),
                title,
                body,
            })?;
            Ok(Value::Null)
        }
        "url.open" => {
            let Url { url } = parse(method, params)?;
            if !manifest.capabilities.allows_url(&url) {
                return Err(denied(
                    "that is no URL with a scheme in capabilities.open_url",
                ));
            }
            if !extension.links.take(Instant::now()) {
                return Err(ApiError::new(
                    ErrorCode::RateLimited,
                    "too many links; wait a few seconds",
                ));
            }
            extension.publish(HostEvent::OpenUrl {
                extension: manifest.id.clone(),
                url,
            })?;
            Ok(Value::Null)
        }
        "palette.respond" => {
            if !manifest.capabilities.palette {
                return Err(denied("palette rows need the palette capability"));
            }
            let Rows { query, rows } = parse(method, params)?;
            check_rows(extension, &rows)?;
            // A late answer is normal while the user types.
            Ok(json!({ "shown": extension.answer_palette(query, rows) }))
        }
        _ => Err(ApiError::new(
            ErrorCode::NotFound,
            format!("there is no method \"{method}\""),
        )),
    }
}

fn describe(command: &Command) -> Value {
    json!({
        "id": command.id.as_str(),
        "title": command.title,
        "subtitle": command.subtitle,
        "category": command.category,
    })
}

fn invoke(extension: &Extension, params: &Value, reply: Reply) {
    let Invoke { id, args } = match parse("commands.invoke", params) {
        Ok(invoke) => invoke,
        Err(error) => return reply(envelope(Err(error))),
    };
    // Before the existence check, so that a denial tells nothing about the commands there are.
    if !extension.manifest.may_invoke(&id) {
        return reply(envelope(Err(denied(format!(
            "the command \"{id}\" is not in capabilities.commands"
        )))));
    }
    let registry = extension.shared.registry.clone();
    // The queue gives a job it has no room for back to nobody, so the reply is kept outside.
    let slot = Arc::new(std::sync::Mutex::new(Some(reply)));
    let job = slot.clone();
    let queued = extension.shared.commands.run(move || {
        let result = registry
            .invoke(&Invocation::with_args(id.as_str(), args))
            .map(|()| Value::Null)
            .map_err(|error| {
                let code = match &error {
                    CommandError::NotFound(_) => ErrorCode::NotFound,
                    CommandError::InvalidArgs { .. } => ErrorCode::Invalid,
                    _ => ErrorCode::Failed,
                };
                ApiError::new(code, error.to_string())
            });
        if let Some(reply) = crate::extension::lock(&job).take() {
            reply(envelope(result));
        }
    });
    if !queued && let Some(reply) = crate::extension::lock(&slot).take() {
        reply(envelope(Err(ExtError::Busy.into())));
    }
}

fn check_rows(extension: &Extension, rows: &[PaletteRow]) -> Result<(), ApiError> {
    if rows.len() > MAX_ROWS {
        return Err(invalid(format!(
            "{} rows; at most {MAX_ROWS} are accepted",
            rows.len()
        )));
    }
    for (i, row) in rows.iter().enumerate() {
        let long = |text: &str| text.chars().count() > MAX_ROW_TEXT;
        if row.id.is_empty() || row.title.trim().is_empty() {
            return Err(invalid(format!("rows[{i}] needs an id and a title")));
        }
        if long(&row.id) || long(&row.title) || long(&row.subtitle) {
            return Err(invalid(format!(
                "rows[{i}] has a text of more than {MAX_ROW_TEXT} characters"
            )));
        }
        extension
            .manifest
            .check_action(&row.action)
            .map_err(|error| denied(format!("rows[{i}]: {error}")))?;
    }
    Ok(())
}
