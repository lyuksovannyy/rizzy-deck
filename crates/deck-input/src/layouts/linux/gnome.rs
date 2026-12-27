//! GNOME, on Wayland and on X11. The layouts are in its settings, which `gsettings` reads. Not run on
//! GNOME yet.
//!
//! Only the shell itself can switch, so [`activate`](LayoutBackend::activate) says how the user does it.
//! The keymap of the compositor holds the active layout and some others, in an order that is not that of
//! the settings, so each layout is made from its name.

use super::super::{LayoutBackend, LayoutEvent, LayoutEvents};
use super::keymap::{self, MAX_GROUPS, Names};
use super::with_locales;
use crate::error::{InputError, Result};
use deck_layout::{Kind, Layout, LayoutId};
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use xkbcommon::xkb;

const SERVICE: &str = "gsettings";
const SCHEMA: &str = "org.gnome.desktop.input-sources";

pub(super) struct Gnome;

/// An entry of the list of input sources.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Source {
    /// A layout: its code and variant.
    Xkb(String, String),
    /// Something else, such as `ibus` and the name of an engine.
    Method(String),
}

/// Reads a list such as `[('xkb', 'us+intl'), ('ibus', 'mozc-jp')]`.
fn sources(list: &str) -> Vec<Source> {
    let mut quoted = list.split('\'').skip(1).step_by(2);
    let mut sources = Vec::new();
    while let (Some(kind), Some(name)) = (quoted.next(), quoted.next()) {
        sources.push(match (kind, name.split_once('+')) {
            ("xkb", Some((code, variant))) => Source::Xkb(code.into(), variant.into()),
            ("xkb", None) => Source::Xkb(name.into(), String::new()),
            _ => Source::Method(name.into()),
        });
    }
    sources
}

/// Reads a list such as `['compose:ralt', 'eurosign:e']`, as one text with commas.
fn options(list: &str) -> String {
    let quoted: Vec<&str> = list.split('\'').skip(1).step_by(2).collect();
    quoted.join(",")
}

/// The most recently used one is the active one. That list is empty until the first switch.
fn active(sources: &[Source], used: &[Source]) -> Option<usize> {
    match used.first() {
        Some(last) => sources.iter().position(|source| source == last),
        None => (!sources.is_empty()).then_some(0),
    }
}

fn get(key: &str) -> Result<String> {
    let output = Command::new("gsettings")
        .args(["get", SCHEMA, key])
        .stdin(Stdio::null())
        .output()
        .map_err(|error| InputError::os("running gsettings", error))?;
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr);
        return Err(InputError::service(SERVICE, message.trim()));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn names(sources: &[(&str, &str)], options: &str) -> Names {
    Names {
        layouts: sources.iter().map(|(code, _)| (*code).into()).collect(),
        variants: sources.iter().map(|(_, name)| (*name).into()).collect(),
        options: options.into(),
        ..Names::default()
    }
}

fn layout(source: &Source, options: &str) -> Result<Layout> {
    match source {
        Source::Xkb(code, variant) => {
            let keymap = keymap::compile(&names(&[(code, variant)], options))?;
            let layouts = keymap::layouts(&keymap);
            let first = layouts.into_iter().next();
            first.ok_or_else(|| InputError::service(SERVICE, "a layout is empty"))
        }
        Source::Method(name) => Ok(Layout {
            id: LayoutId::new(name),
            name: name.clone(),
            languages: Vec::new(),
            kind: Kind::InputMethod,
        }),
    }
}

impl Gnome {
    pub fn open() -> Result<Self> {
        get("sources").map(|_| Self)
    }

    /// One keymap with all layouts, for [`KeyState`](super::KeyState).
    pub fn keymap(&self) -> Result<(xkb::Keymap, Vec<Option<u32>>)> {
        let (sources, options) = (sources(&get("sources")?), options(&get("xkb-options")?));
        let (layouts, groups) = grouped(&sources);
        if layouts.len() > MAX_GROUPS {
            return Err(InputError::unsupported(
                "Following more than four keyboard layouts",
                "remove a layout in the settings of GNOME",
            ));
        }
        Ok((keymap::compile(&names(&layouts, &options))?, groups))
    }
}

/// The layouts among the sources, and the number of each source among them.
fn grouped(sources: &[Source]) -> (Vec<(&str, &str)>, Vec<Option<u32>>) {
    let mut layouts = Vec::new();
    let groups = sources
        .iter()
        .map(|source| {
            let Source::Xkb(code, variant) = source else {
                return None;
            };
            layouts.push((code.as_str(), variant.as_str()));
            u32::try_from(layouts.len() - 1).ok()
        })
        .collect();
    (layouts, groups)
}

impl LayoutBackend for Gnome {
    fn name(&self) -> &'static str {
        "gnome"
    }

    fn list(&self) -> Result<Vec<Layout>> {
        let options = options(&get("xkb-options")?);
        let layouts: Result<Vec<_>> = sources(&get("sources")?)
            .iter()
            .map(|source| layout(source, &options))
            .collect();
        layouts.map(with_locales)
    }

    fn active(&self) -> Result<Option<usize>> {
        let used = sources(&get("mru-sources")?);
        Ok(active(&sources(&get("sources")?), &used))
    }

    fn activate(&self, _: usize) -> Result<()> {
        Err(InputError::unsupported(
            "Switching the keyboard layout",
            "GNOME lets only its own Shell do it. Switch it with Super+Space",
        ))
    }

    fn watch(&self) -> Result<LayoutEvents> {
        let error = |error| InputError::os("watching the settings with gsettings", error);
        let mut child = Command::new("gsettings")
            .args(["monitor", SCHEMA])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(error)?;
        let output = child.stdout.take();
        let (sender, receiver) = flume::unbounded();
        let thread = std::thread::Builder::new()
            .name("deck-gnome-layout".into())
            .spawn(move || {
                let lines = output.into_iter().flat_map(|it| BufReader::new(it).lines());
                for line in lines.map_while(Result::ok) {
                    let event = match line.split_once(": ") {
                        Some(("mru-sources", used)) => get("sources")
                            .ok()
                            .and_then(|list| active(&sources(&list), &sources(used)))
                            .map(LayoutEvent::Active),
                        Some(("sources" | "xkb-options", _)) => Some(LayoutEvent::ListChanged),
                        _ => None,
                    };
                    if let Some(event) = event
                        && sender.send(event).is_err()
                    {
                        break;
                    }
                }
            });
        let mut stop = move || {
            // Its end ends the thread's read.
            let _ = child.kill();
            let _ = child.wait();
        };
        if let Err(problem) = thread {
            stop();
            return Err(error(problem));
        }
        Ok(LayoutEvents::new(receiver, stop))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = "[('xkb', 'us+intl'), ('ibus', 'mozc-jp'), ('xkb', 'ru')]\n";

    #[test]
    fn sources_are_read() {
        let us = Source::Xkb("us".into(), "intl".into());
        let ru = Source::Xkb("ru".into(), String::new());
        let list = [us, Source::Method("mozc-jp".into()), ru];
        assert_eq!(sources(LIST), list);
        assert_eq!(sources("@a(ss) []"), []);
        assert_eq!(
            options("['compose:ralt', 'eurosign:e']"),
            "compose:ralt,eurosign:e"
        );
        assert_eq!(options("@as []"), "");
    }

    #[test]
    fn the_last_used_source_is_active() {
        let list = sources(LIST);
        assert_eq!(
            active(&list, &sources("[('xkb', 'ru'), ('xkb', 'us+intl')]")),
            Some(2)
        );
        assert_eq!(active(&list, &[]), Some(0));
        assert_eq!(active(&list, &sources("[('xkb', 'de')]")), None);
        assert_eq!(active(&[], &[]), None);
    }

    #[test]
    fn input_methods_have_no_place_in_the_keymap() {
        let list = sources(LIST);
        let (layouts, groups) = grouped(&list);
        assert_eq!(layouts, [("us", "intl"), ("ru", "")]);
        assert_eq!(groups, [Some(0), None, Some(1)]);
        assert_eq!(layout(&list[1], "").unwrap().kind, Kind::InputMethod);
    }
}
