//! The applications to choose from, by the names that lists of apps know them by.

use super::picker::Choice;
use crate::services::Services;
use crate::shell::APP_ID;
use deck_input::FocusedWindow;
use deck_routing::NodeClass;

/// The name of a window's application for a list: its process, or what the system calls it.
pub fn name_of(window: &FocusedWindow) -> Option<String> {
    let executable = || {
        let name = window.executable.as_ref()?.file_name()?;
        Some(name.to_string_lossy().into_owned())
    };
    let name = (window.process.clone())
        .or_else(executable)
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| window.app_id.clone());
    let name = name.strip_suffix(".exe").unwrap_or(&name).to_owned();
    (!name.is_empty()).then_some(name)
}

/// Whether it is a window of this program, which is never meant.
pub fn is_own(window: &FocusedWindow) -> bool {
    window.pid == Some(std::process::id()) || window.app_id == APP_ID
}

/// The applications that are running.
pub struct Running {
    /// Those that have a window or make a sound.
    pub choices: Vec<Choice>,
    /// Why those with a window are missing.
    pub problem: Option<String>,
}

/// The applications that are running. Asks the desktop, so not on the main thread.
pub fn running(services: &Services) -> Running {
    let mut choices: Vec<Choice> = Vec::new();
    let mut add = |id: String, detail: String, icon: &'static str, section: &'static str| {
        let known = |choice: &Choice| choice.id.eq_ignore_ascii_case(&id);
        if !choices.iter().any(known) {
            choices.push(Choice {
                title: id.clone().into(),
                id,
                detail: detail.into(),
                icon: icon.into(),
                section: section.into(),
                ..Default::default()
            });
        }
    };
    let (windows, problem) = match services.input.windows() {
        Ok(windows) => (windows, None),
        Err(error) => (Vec::new(), Some(error.to_string())),
    };
    for window in &windows {
        if let Some(name) = name_of(window).filter(|_| !is_own(window)) {
            add(name, window.title.clone(), "app-window", "Open windows");
        }
    }
    if let Ok(graph) = services.routing.graph() {
        for node in graph.nodes.values() {
            let is_app = matches!(
                node.class,
                NodeClass::PlaybackStream | NodeClass::RecordingStream
            );
            let is_own = node.app.process_id == Some(std::process::id());
            if is_app && !is_own && !node.is_filter && !node.app.binary.is_empty() {
                let name = node.app.binary.clone();
                add(
                    name,
                    node.app.name.clone(),
                    "volume-2",
                    "Playing or recording",
                );
            }
        }
    }
    choices.sort_by(|a, b| {
        let place = |choice: &Choice| choice.section != "Open windows";
        (place(a), a.title.to_lowercase()).cmp(&(place(b), b.title.to_lowercase()))
    });
    Running { choices, problem }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_are_named_as_the_engine_compares_them() {
        let window = |process: Option<&str>, app_id: &str, path: Option<&str>| FocusedWindow {
            app_id: app_id.into(),
            title: String::new(),
            pid: None,
            process: process.map(Into::into),
            executable: path.map(Into::into),
            ..FocusedWindow::default()
        };
        let name = |window: FocusedWindow| name_of(&window);
        assert_eq!(
            name(window(Some("notepad.exe"), "Notepad", None)).as_deref(),
            Some("notepad")
        );
        assert_eq!(
            name(window(None, "org.kde.kate", Some("/usr/bin/kate"))).as_deref(),
            Some("kate")
        );
        assert_eq!(
            name(window(None, "org.kde.kate", None)).as_deref(),
            Some("org.kde.kate")
        );
        assert_eq!(name(window(None, "", None)), None);
    }
}
