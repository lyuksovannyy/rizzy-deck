//! What the two HTTP backends share: requests, streaming, cancellation and error mapping.

use crate::chat::CancelToken;
use crate::settings::Timeouts;
use crate::sse::{SseEvent, SseParser};
use crate::types::one_line;
use crate::{AiError, ApiKey, TimeoutKind};
use serde_json::Value;
use std::io::Read;
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use ureq::http::{HeaderValue, Response};
use ureq::tls::TlsConfig;
use ureq::{Agent, Body, Timeout};

/// The most that is read of a JSON answer, such as a list of models.
const MAX_JSON: u64 = 32 * 1024 * 1024;
/// The most that is read of an error page.
const MAX_ERROR: u64 = 64 * 1024;

/// How to call one server.
#[derive(Debug, Clone)]
pub(crate) struct Client {
    /// Without a slash at the end.
    pub base_url: String,
    /// Headers other than the credentials.
    pub headers: Vec<(&'static str, String)>,
    pub auth: Option<Auth>,
    pub timeouts: Timeouts,
}

#[derive(Debug, Clone)]
pub(crate) enum Auth {
    /// `Authorization: Bearer <key>`
    Bearer(ApiKey),
    /// `x-api-key: <key>`
    XApiKey(ApiKey),
}

impl Auth {
    fn key(&self) -> &ApiKey {
        match self {
            Self::Bearer(key) | Self::XApiKey(key) => key,
        }
    }
}

/// Bring a base URL into shape, and refuse what cannot work.
pub(crate) fn check_base_url(provider: &str, url: &str) -> Result<String, AiError> {
    let invalid = |reason: String| AiError::InvalidConfig {
        provider: provider.to_owned(),
        reason,
    };
    let url = url.trim().trim_end_matches('/');
    let parsed: ureq::http::Uri = url
        .parse()
        .map_err(|error| invalid(format!("the address {url:?} is not valid: {error}")))?;
    let known = matches!(parsed.scheme_str(), Some("http" | "https"));
    if !known || parsed.host().is_none() {
        return Err(invalid(format!(
            "the address {url:?} must start with http:// or https://"
        )));
    }
    if parsed.query().is_some() {
        return Err(invalid(format!(
            "the address {url:?} must not have a query"
        )));
    }
    Ok(url.to_owned())
}

/// Whether what is sent to this address can be read on the way: it is `http://`, and not on this
/// computer. The user's own network counts as "on the way".
pub fn sends_in_clear(base_url: &str) -> bool {
    let Ok(url) = base_url.trim().parse::<ureq::http::Uri>() else {
        return false;
    };
    let host = url.host().unwrap_or_default();
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let is_here = match host.parse::<std::net::IpAddr>() {
        Ok(ip) => ip.to_canonical().is_loopback(),
        Err(_) => host.eq_ignore_ascii_case("localhost"),
    };
    url.scheme_str() == Some("http") && !is_here
}

/// Refuse to send a key where others can read it, unless the user allowed that.
pub(crate) fn check_key_is_safe(
    provider: &str,
    base_url: &str,
    allowed: bool,
) -> Result<(), AiError> {
    if allowed || !sends_in_clear(base_url) {
        return Ok(());
    }
    Err(AiError::UnencryptedKey {
        provider: provider.to_owned(),
    })
}

/// The environment variable that usually holds the key for a vendor's own server, or an empty string.
/// A vendor's key must not go anywhere else unless the user says so.
pub(crate) fn official_key_env(base_url: &str) -> &'static str {
    let Ok(url) = base_url.trim().parse::<ureq::http::Uri>() else {
        return "";
    };
    if url.scheme_str() != Some("https") {
        return "";
    }
    match url.host().map(str::to_ascii_lowercase).as_deref() {
        Some("api.anthropic.com") => "ANTHROPIC_API_KEY",
        Some("api.openai.com") => "OPENAI_API_KEY",
        Some("openrouter.ai") => "OPENROUTER_API_KEY",
        _ => "",
    }
}

/// The variable to look for a key in: the configured one, or else the server's usual one.
pub(crate) fn key_env(configured: &str, base_url: &str) -> String {
    match configured.trim() {
        "" => official_key_env(base_url).to_owned(),
        name => name.to_owned(),
    }
}

impl Client {
    fn agent(&self) -> Agent {
        // Deprecated in favor of aws-lc for its post-quantum key exchange. That one needs CMake and a
        // much larger C build on each platform; every server still takes the classic key exchange.
        #[allow(deprecated)]
        let crypto = rustls::crypto::ring::default_provider();
        let tls = TlsConfig::builder()
            .unversioned_rustls_crypto_provider(Arc::new(crypto))
            .build();
        // One agent per request: `shutdown` ends all requests of an agent.
        Agent::config_builder()
            .http_status_as_error(false)
            // A redirect would send the key and the prompt to an address nobody configured.
            .max_redirects(0)
            .max_redirects_will_error(false)
            .user_agent(concat!("rizzy-deck/", env!("CARGO_PKG_VERSION")))
            .tls_config(tls)
            .timeout_resolve(Some(self.timeouts.connect))
            .timeout_connect(Some(self.timeouts.connect))
            .timeout_per_read(self.timeouts.idle)
            .timeout_per_write(self.timeouts.idle)
            .timeout_global(self.timeouts.total)
            .build()
            .new_agent()
    }

    fn call(
        &self,
        agent: &Agent,
        path: &str,
        accept: &str,
        body: Option<&Value>,
    ) -> Result<Response<Body>, AiError> {
        let url = format!("{}{path}", self.base_url);
        let mut headers: Vec<(&str, HeaderValue)> = vec![("accept", header(accept)?)];
        for (name, value) in &self.headers {
            headers.push((name, header(value)?));
        }
        if let Some(auth) = &self.auth {
            let (name, mut value) = match auth {
                Auth::Bearer(key) => (
                    "authorization",
                    header(&format!("Bearer {}", key.expose()))?,
                ),
                Auth::XApiKey(key) => ("x-api-key", header(key.expose())?),
            };
            value.set_sensitive(true);
            headers.push((name, value));
        }
        let result = match body {
            Some(body) => {
                let mut request = agent.post(&url).header("content-type", "application/json");
                for (name, value) in headers {
                    request = request.header(name, value);
                }
                request.send(body.to_string())
            }
            None => {
                let mut request = agent.get(&url);
                for (name, value) in headers {
                    request = request.header(name, value);
                }
                request.call()
            }
        };
        let response = result.map_err(transport_error)?;
        if response.status().is_success() {
            Ok(response)
        } else {
            Err(self.status_error(response))
        }
    }

    /// Get a JSON document, or post `body` for one. Blocks.
    pub(crate) fn json(
        &self,
        path: &str,
        body: Option<&Value>,
        cancel: &CancelToken,
    ) -> Result<Value, AiError> {
        // Listings are short, so do not wait as long as for a model that has to be loaded.
        let mut client = self.clone();
        let limit = Duration::from_secs(30);
        client.timeouts.total = Some(self.timeouts.total.map_or(limit, |total| total.min(limit)));
        let agent = client.agent();
        let to_stop = agent.clone();
        cancel.on_cancel(move || to_stop.shutdown());
        read_json(client.call(&agent, path, "application/json", body)?)
    }

    /// Post `body` and hand every event to `on_event` until it returns `Break` or the stream ends.
    ///
    /// `on_json` gets the answer instead if the server ignores `stream` and sends plain JSON.
    pub(crate) fn stream(
        &self,
        path: &str,
        body: &Value,
        cancel: &CancelToken,
        mut on_event: impl FnMut(SseEvent) -> Result<Flow, AiError>,
        on_json: impl FnOnce(Value) -> Result<(), AiError>,
    ) -> Result<(), AiError> {
        let agent = self.agent();
        let to_stop = agent.clone();
        // Shuts the socket down, which ends a read in progress on every platform.
        cancel.on_cancel(move || to_stop.shutdown());
        let response = self.call(&agent, path, "text/event-stream", Some(body))?;
        let is_json = response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.trim_start().starts_with("application/json"));
        if is_json {
            return on_json(read_json(response)?);
        }
        let mut reader = response.into_body().into_reader();
        let mut parser = SseParser::default();
        let mut buffer = vec![0; 16 * 1024];
        loop {
            let count = match reader.read(&mut buffer) {
                Ok(count) => count,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(transport_error(ureq::Error::from(error))),
            };
            if cancel.is_cancelled() {
                return Err(AiError::Cancelled);
            }
            if count == 0 {
                if let Some(event) = parser.finish() {
                    on_event(event)?;
                }
                return Ok(());
            }
            for event in parser.feed(&buffer[..count])? {
                if let Flow::Break = on_event(event)? {
                    return Ok(());
                }
            }
        }
    }

    fn status_error(&self, response: Response<Body>) -> AiError {
        let status = response.status().as_u16();
        if response.status().is_redirection() {
            let location = response.headers().get("location");
            let location = location
                .and_then(|l| l.to_str().ok())
                .unwrap_or("elsewhere");
            let message = format!("the server redirects to {location}; use that address instead");
            return AiError::Http {
                status,
                kind: None,
                message,
            };
        }
        let retry_after = retry_after(response.headers(), SystemTime::now());
        let mut text = Vec::new();
        // An incomplete message is better than none.
        let _ = response
            .into_body()
            .into_reader()
            .take(MAX_ERROR)
            .read_to_end(&mut text);
        let text = String::from_utf8_lossy(&text);
        let (kind, message) = match serde_json::from_str::<Value>(&text) {
            Ok(value) => describe_error(&value),
            // Proxies answer with HTML pages, which help nobody.
            Err(_) if text.trim_start().starts_with('<') => (None, None),
            Err(_) => (
                None,
                Some(one_line(&text, 300)).filter(|text| !text.is_empty()),
            ),
        };
        let message = message.unwrap_or_else(|| {
            let reason = ureq::http::StatusCode::from_u16(status).ok();
            let reason = reason.and_then(|status| status.canonical_reason());
            reason.unwrap_or("no explanation").to_owned()
        });
        let message = self.redact(&message);
        // OpenAI also answers 429 when the account has no credit left, which waiting does not fix.
        if status == 429 && kind.as_deref() != Some("insufficient_quota") {
            return AiError::RateLimited {
                retry_after,
                message,
            };
        }
        AiError::Http {
            status,
            kind,
            message,
        }
    }

    /// An error object inside an answer that had started well.
    pub(crate) fn stream_error(&self, value: &Value) -> AiError {
        let (kind, message) = describe_error(value);
        let message = message.unwrap_or_else(|| "the server gave no reason".to_owned());
        let message = self.redact(&message);
        let is_limit = matches!(
            kind.as_deref(),
            Some("rate_limit_error" | "rate_limit_exceeded")
        );
        match error_status(value) {
            // As in `status_error`, an empty account is not a matter of waiting.
            Some(429) if kind.as_deref() != Some("insufficient_quota") => AiError::RateLimited {
                retry_after: None,
                message,
            },
            _ if is_limit => AiError::RateLimited {
                retry_after: None,
                message,
            },
            Some(status) => AiError::Http {
                status,
                kind,
                message,
            },
            None => AiError::Stream { kind, message },
        }
    }

    fn redact(&self, message: &str) -> String {
        match &self.auth {
            Some(auth) => auth.key().redact(message),
            None => message.to_owned(),
        }
    }
}

/// Whether to read on.
pub(crate) enum Flow {
    Continue,
    Break,
}

fn header(value: &str) -> Result<HeaderValue, AiError> {
    // The value is not quoted, it may be a key.
    HeaderValue::from_str(value)
        .map_err(|_| AiError::InvalidRequest("a header has invalid characters".to_owned()))
}

fn read_json(response: Response<Body>) -> Result<Value, AiError> {
    let mut text = Vec::new();
    response
        .into_body()
        .into_reader()
        .take(MAX_JSON)
        .read_to_end(&mut text)
        .map_err(|error| transport_error(ureq::Error::from(error)))?;
    serde_json::from_slice(&text)
        .map_err(|error| AiError::Protocol(format!("the answer is not valid JSON: {error}")))
}

/// Find the type and message in the error formats that are around.
fn describe_error(value: &Value) -> (Option<String>, Option<String>) {
    let error = value.get("error").unwrap_or(value);
    if let Some(message) = error.as_str() {
        return (None, Some(message.to_owned()));
    }
    let text = |value: &Value| match value {
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    };
    // Anthropic's type is specific. OpenAI's code is, if there is one, except for bare numbers, with
    // which OpenRouter sends a type of its own.
    let code = error.get("code").filter(|code| code.is_string());
    let kind = code
        .and_then(text)
        .or_else(|| error.pointer("/metadata/error_type").and_then(text))
        .or_else(|| error.get("type").and_then(text));
    let message = ["message", "detail"]
        .iter()
        .find_map(|key| error.get(key).and_then(text));
    (kind, message)
}

/// The HTTP status that OpenRouter, vLLM and others put into the `code` of an error in a stream.
fn error_status(value: &Value) -> Option<u16> {
    let code = value.pointer("/error/code")?.as_u64()?;
    u16::try_from(code).ok().filter(|s| (400..600).contains(s))
}

/// The wait in `retry-after-ms`, or `retry-after` as seconds or as a date.
fn retry_after(headers: &ureq::http::HeaderMap, now: SystemTime) -> Option<Duration> {
    let get = |name: &str| headers.get(name)?.to_str().ok().map(str::trim);
    let seconds = |value: f64| Duration::try_from_secs_f64(value).ok();
    if let Some(ms) = get("retry-after-ms").and_then(|ms| ms.parse::<f64>().ok()) {
        return seconds(ms / 1000.0);
    }
    let value = get("retry-after")?;
    match value.parse::<f64>() {
        Ok(value) => seconds(value),
        Err(_) => {
            let date = httpdate::parse_http_date(value).ok()?;
            Some(date.duration_since(now).unwrap_or_default())
        }
    }
}

fn transport_error(error: ureq::Error) -> AiError {
    match error {
        ureq::Error::Timeout(kind) => AiError::Timeout(match kind {
            Timeout::Resolve | Timeout::Connect => TimeoutKind::Connect,
            Timeout::Global | Timeout::PerCall => TimeoutKind::Total,
            _ => TimeoutKind::Idle,
        }),
        ureq::Error::HostNotFound => AiError::Network("the server's name is not known".to_owned()),
        ureq::Error::Io(error) if error.kind() == std::io::ErrorKind::ConnectionRefused => {
            AiError::Network("the connection was refused; is the server running?".to_owned())
        }
        error => AiError::Network(error.to_string()),
    }
}

/// Parse the data of an event.
pub(crate) fn event_json(event: &SseEvent) -> Result<Value, AiError> {
    serde_json::from_str(&event.data)
        .map_err(|error| AiError::Protocol(format!("an event is not valid JSON: {error}")))
}

/// A string field, or an empty string.
pub(crate) fn str_field<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// A counter, or 0.
pub(crate) fn count(value: &Value, pointer: &str) -> u64 {
    value.pointer(pointer).and_then(Value::as_u64).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ureq::http::HeaderMap;

    #[test]
    fn retry_after_in_all_forms() {
        let parse = |name: &'static str, value: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(name, value.parse().unwrap());
            let now = httpdate::parse_http_date("Thu, 24 Dec 2026 21:00:00 GMT").unwrap();
            retry_after(&headers, now)
        };
        assert_eq!(parse("retry-after", "12"), Some(Duration::from_secs(12)));
        assert_eq!(
            parse("retry-after-ms", "1500"),
            Some(Duration::from_millis(1500))
        );
        assert_eq!(
            parse("retry-after", "Thu, 24 Dec 2026 21:01:00 GMT"),
            Some(Duration::from_secs(60))
        );
        assert_eq!(
            parse("retry-after", "Thu, 24 Dec 2026 20:01:00 GMT"),
            Some(Duration::ZERO)
        );
        assert_eq!(parse("retry-after", "-1"), None);
        assert_eq!(parse("retry-after", "soon"), None);
    }

    #[test]
    fn errors_of_many_servers() {
        let describe = |text: &str| describe_error(&serde_json::from_str(text).unwrap());
        let is =
            |kind: Option<&str>, message: &str| (kind.map(str::to_owned), Some(message.to_owned()));
        assert_eq!(
            describe(r#"{"type":"error","error":{"type":"authentication_error","message":"m"}}"#),
            is(Some("authentication_error"), "m")
        );
        assert_eq!(
            describe(r#"{"error":{"type":"t","code":"invalid_api_key","message":"m"}}"#),
            is(Some("invalid_api_key"), "m")
        );
        assert_eq!(
            describe(r#"{"error":{"type":"t","code":502,"message":"m"}}"#),
            is(Some("t"), "m")
        );
        assert_eq!(describe(r#"{"error":"m"}"#), is(None, "m"));
        assert_eq!(describe(r#"{"detail":"m"}"#), is(None, "m"));
        assert_eq!(describe("[]"), (None, None));
    }

    #[test]
    fn errors_inside_a_stream() {
        let client = Client {
            base_url: String::new(),
            headers: Vec::new(),
            auth: None,
            timeouts: crate::AiSettings::default().timeouts(),
        };
        let error = |text: &str| client.stream_error(&serde_json::from_str(text).unwrap());
        for limited in [
            r#"{"error":{"code":429,"message":"m","metadata":{"error_type":"rate_limit_exceeded"}}}"#,
            r#"{"error":{"code":429,"message":"m"}}"#,
            r#"{"error":{"type":"requests","code":"rate_limit_exceeded","message":"m"}}"#,
            r#"{"type":"error","error":{"type":"rate_limit_error","message":"m"}}"#,
        ] {
            let expected = AiError::RateLimited {
                retry_after: None,
                message: "m".into(),
            };
            assert_eq!(error(limited), expected, "{limited}");
        }
        for (failure, status) in [
            (r#"{"error":{"code":502,"message":"m"}}"#, Some(502)),
            (r#"{"error":{"code":408,"message":"m"}}"#, Some(408)),
            (
                r#"{"error":{"message":"m","metadata":{"error_type":"provider_overloaded"}}}"#,
                None,
            ),
            (r#"{"error":{"code":400,"message":"m"}}"#, Some(400)),
            (
                r#"{"error":{"code":429,"type":"insufficient_quota","message":"m"}}"#,
                Some(429),
            ),
            // Not a status.
            (r#"{"error":{"code":7,"message":"m"}}"#, None),
        ] {
            let found = match error(failure) {
                AiError::Http { status, .. } => Some(status),
                AiError::Stream { .. } => None,
                other => panic!("{other:?} for {failure}"),
            };
            assert_eq!(found, status, "{failure}");
        }
    }

    #[test]
    fn vendor_keys_belong_to_the_vendor() {
        let openai = "https://api.openai.com/v1";
        assert_eq!(key_env("", openai), "OPENAI_API_KEY");
        assert_eq!(key_env("MINE", openai), "MINE");
        for other in [
            "https://llm.example.com/v1",
            "http://api.openai.com/v1",
            "https://api.openai.com.example.com/v1",
            "https://api.openai.com@example.com/v1",
            "https://example.com/api.openai.com",
            "",
        ] {
            assert_eq!(key_env("", other), "", "{other}");
        }
    }

    #[test]
    fn base_urls() {
        assert_eq!(
            check_base_url("p", " http://a:1/v1/ ").unwrap(),
            "http://a:1/v1"
        );
        for bad in [
            "",
            "localhost:1",
            "ftp://a",
            "http://",
            "https://a/?b=c",
            "a b",
        ] {
            assert!(check_base_url("p", bad).is_err(), "{bad}");
        }
    }
}
