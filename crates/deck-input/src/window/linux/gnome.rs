//! GNOME on Wayland. The shell keeps windows to itself: its `Introspect` interface answers only a
//! few programs of GNOME, or everyone in the shell's unsafe mode. So this also asks two extensions
//! that give the information away, and without any of them it says what to install.

use super::with_process;
use crate::error::{InputError, Result};
use crate::window::{FocusedWindow, WindowEvents, WindowWatcher, poll};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use zbus::blocking::{Connection, connection};
use zbus::zvariant::OwnedValue;

const SHELL: &str = "org.gnome.Shell";
const INTERVAL: Duration = Duration::from_millis(500);

/// Watches the focused window of GNOME Shell.
pub struct GnomeWatcher(Arc<Shell>);

struct Shell {
    connection: Connection,
    source: Source,
}

/// Who tells the focused window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    /// `org.gnome.Shell.Introspect`.
    Introspect,
    /// The extension "Focused Window D-Bus" (focused-window-dbus@flexagoon.com).
    FocusedWindow,
    /// The extension "Window Calls" (window-calls@domandoman.xyz).
    WindowCalls,
}

impl GnomeWatcher {
    /// Finds out who can tell the focused window.
    pub fn open() -> Result<Self> {
        let connection = connection::Builder::session()
            .and_then(|builder| builder.method_timeout(Duration::from_secs(2)).build())
            .map_err(|error| InputError::service("GNOME Shell", error))?;
        let mut shell = Shell {
            connection,
            source: Source::Introspect,
        };
        for source in [
            Source::Introspect,
            Source::FocusedWindow,
            Source::WindowCalls,
        ] {
            shell.source = source;
            match shell.current() {
                Ok(_) => return Ok(Self(Arc::new(shell))),
                Err(error) => log::debug!("GNOME does not answer {source:?}: {error}"),
            }
        }
        Err(InputError::unsupported(
            "finding the focused window on GNOME",
            "GNOME hides windows from applications. Install the extension \"Focused Window D-Bus\" \
             (https://extensions.gnome.org/extension/5592/focused-window-d-bus/) or \"Window \
             Calls\" (https://extensions.gnome.org/extension/4724/window-calls/), then log in \
             again",
        ))
    }
}

impl Shell {
    fn call(&self, path: &str, interface: &str, method: &str) -> zbus::Result<zbus::Message> {
        self.connection
            .call_method(Some(SHELL), path, Some(interface), method, &())
    }

    /// What `Introspect` says about every window.
    fn introspect(&self) -> Result<HashMap<u64, Properties>> {
        self.call(
            "/org/gnome/Shell/Introspect",
            "org.gnome.Shell.Introspect",
            "GetWindows",
        )
        .and_then(|reply| reply.body().deserialize())
        .map_err(|error| InputError::service("GNOME Shell", error))
    }

    /// What the extension "Window Calls" says about every window.
    fn list(&self) -> Result<String> {
        self.call(
            "/org/gnome/Shell/Extensions/Windows",
            "org.gnome.Shell.Extensions.Windows",
            "List",
        )
        .and_then(|reply| reply.body().deserialize())
        .map_err(|error| InputError::service("GNOME Shell", error))
    }

    fn windows(&self) -> Result<Vec<FocusedWindow>> {
        match self.source {
            Source::Introspect => Ok(all_introspected(&self.introspect()?)),
            Source::WindowCalls => all_window_calls(&self.list()?),
            Source::FocusedWindow => Err(InputError::unsupported(
                "listing the open windows on GNOME",
                "the extension \"Focused Window D-Bus\" only tells the focused one. \"Window \
                 Calls\" (https://extensions.gnome.org/extension/4724/window-calls/) tells all",
            )),
        }
    }

    fn current(&self) -> Result<Option<FocusedWindow>> {
        let service = |error: zbus::Error| InputError::service("GNOME Shell", error);
        match self.source {
            Source::Introspect => Ok(introspected(&self.introspect()?)),
            Source::FocusedWindow => {
                let json: String = self
                    .call(
                        "/org/gnome/shell/extensions/FocusedWindow",
                        "org.gnome.shell.extensions.FocusedWindow",
                        "Get",
                    )
                    .and_then(|reply| reply.body().deserialize())
                    .map_err(service)?;
                focused_window(&json)
            }
            Source::WindowCalls => {
                let Some(mut window) = window_calls(&self.list()?)? else {
                    return Ok(None);
                };
                if window.title.is_none() {
                    // Older versions list windows without titles.
                    window.title = self
                        .connection
                        .call_method(
                            Some(SHELL),
                            "/org/gnome/Shell/Extensions/Windows",
                            Some("org.gnome.Shell.Extensions.Windows"),
                            "GetTitle",
                            &(window.id,),
                        )
                        .and_then(|reply| reply.body().deserialize())
                        .ok();
                }
                Ok(Some(window.into()))
            }
        }
    }
}

impl WindowWatcher for GnomeWatcher {
    fn backend(&self) -> &'static str {
        "gnome-shell"
    }

    fn current(&self) -> Result<Option<FocusedWindow>> {
        self.0.current()
    }

    fn windows(&self) -> Result<Vec<FocusedWindow>> {
        self.0.windows()
    }

    fn watch(&self) -> Result<WindowEvents> {
        let shell = self.0.clone();
        poll(INTERVAL, move || shell.current())
    }
}

/// What `Introspect` says about a window.
type Properties = HashMap<String, OwnedValue>;

fn introspected(windows: &HashMap<u64, Properties>) -> Option<FocusedWindow> {
    let has_focus = |window: &Properties| {
        window
            .get("has-focus")
            .and_then(|value| bool::try_from(value).ok())
            .unwrap_or(false)
    };
    let mut windows = windows.iter();
    let (id, window) = windows.find(|(_, window)| has_focus(window))?;
    Some(described(*id, window))
}

/// Every window, in the order in which they were opened.
fn all_introspected(windows: &HashMap<u64, Properties>) -> Vec<FocusedWindow> {
    let mut ids: Vec<_> = windows.keys().collect();
    ids.sort_unstable();
    ids.into_iter()
        .map(|id| described(*id, &windows[id]))
        .collect()
}

fn described(id: u64, window: &Properties) -> FocusedWindow {
    let text = |key: &str| {
        window
            .get(key)
            .and_then(|value| <&str>::try_from(value).ok())
            .map(str::to_owned)
    };
    let pid = window
        .get("pid")
        .and_then(|value| u32::try_from(value).ok());
    // The app id is the name of the desktop file, and "window:<n>" without one.
    let app_id = text("app-id")
        .map(|id| id.trim_end_matches(".desktop").to_owned())
        .filter(|id| !id.is_empty() && !id.starts_with("window:"))
        .or_else(|| text("wm-class"));
    let (app_id, title) = (
        app_id.unwrap_or_default(),
        text("title").unwrap_or_default(),
    );
    FocusedWindow {
        id: Some(id.to_string()),
        ..with_process(app_id, title, pid)
    }
}

/// A window as both extensions describe it.
#[derive(Debug, Deserialize)]
struct ExtensionWindow {
    #[serde(default)]
    id: u32,
    #[serde(default)]
    wm_class: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    pid: Option<u32>,
    #[serde(default)]
    focus: bool,
}

impl From<ExtensionWindow> for FocusedWindow {
    fn from(window: ExtensionWindow) -> Self {
        let app_id = window.wm_class.unwrap_or_default();
        FocusedWindow {
            // 0 where the extension does not tell.
            id: (window.id != 0).then(|| window.id.to_string()),
            ..with_process(app_id, window.title.unwrap_or_default(), window.pid)
        }
    }
}

fn broken(error: serde_json::Error) -> InputError {
    InputError::service("a GNOME Shell extension", error)
}

/// One window, or `{}`.
fn focused_window(json: &str) -> Result<Option<FocusedWindow>> {
    let window: ExtensionWindow = serde_json::from_str(json).map_err(broken)?;
    Ok((window.wm_class.is_some() || window.title.is_some()).then(|| window.into()))
}

/// All windows; the focused one is marked.
fn window_calls(json: &str) -> Result<Option<ExtensionWindow>> {
    let windows: Vec<ExtensionWindow> = serde_json::from_str(json).map_err(broken)?;
    Ok(windows.into_iter().find(|window| window.focus))
}

fn all_window_calls(json: &str) -> Result<Vec<FocusedWindow>> {
    let windows: Vec<ExtensionWindow> = serde_json::from_str(json).map_err(broken)?;
    Ok(windows.into_iter().map(Into::into).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::zvariant::Value;

    fn value(value: impl Into<Value<'static>>) -> OwnedValue {
        value.into().try_into().unwrap()
    }

    #[test]
    fn introspection_marks_the_focus() {
        let window = |app: &'static str, focus: bool| {
            HashMap::from([
                ("app-id".to_owned(), value(app)),
                ("wm-class".to_owned(), value("Class")),
                ("title".to_owned(), value("Title")),
                ("has-focus".to_owned(), value(focus)),
            ])
        };
        let mut windows = HashMap::from([
            (1, window("org.gnome.Nautilus.desktop", false)),
            (2, window("org.gnome.TextEditor.desktop", true)),
        ]);
        let all = all_introspected(&windows);
        let names: Vec<_> = all.iter().map(|window| &window.app_id[..]).collect();
        assert_eq!(names, ["org.gnome.Nautilus", "org.gnome.TextEditor"]);
        let found = introspected(&windows).unwrap();
        assert_eq!(found.app_id, "org.gnome.TextEditor");
        assert_eq!(found.title, "Title");
        assert_eq!(found.id.as_deref(), Some("2"));
        windows.insert(2, window("window:12", true));
        assert_eq!(introspected(&windows).unwrap().app_id, "Class");
        windows.remove(&2);
        assert_eq!(introspected(&windows), None);
    }

    #[test]
    fn extensions_are_read() {
        let window = focused_window(r#"{"title":"T","wm_class":"firefox","pid":0,"x":1}"#);
        let window = window.unwrap().unwrap();
        assert_eq!((&*window.app_id, window.id), ("firefox", None));
        assert_eq!(focused_window("{}").unwrap(), None);
        let list =
            r#"[{"wm_class":"a","id":1,"focus":false},{"wm_class":"b","id":2,"focus":true}]"#;
        assert_eq!(window_calls(list).unwrap().unwrap().id, 2);
        let all = all_window_calls(list).unwrap();
        let names: Vec<_> = all.iter().map(|window| &window.app_id[..]).collect();
        assert_eq!(names, ["a", "b"]);
        assert_eq!(all[1].id.as_deref(), Some("2"));
        assert!(window_calls("[]").unwrap().is_none());
        assert!(window_calls("nonsense").is_err());
    }
}
