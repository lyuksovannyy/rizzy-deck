//! KWin. It runs scripts, and a script knows where the pointer is and can call D-Bus. So a script
//! of one line is loaded for each question, as KWin cannot call a script that is already running.

use super::linux::{ANSWER_WITHIN, parse_position};
use crate::geometry::Point;
use deck_core::flume::{self, Receiver, Sender};
use std::path::PathBuf;
use std::time::Duration;
use zbus::blocking::{Connection, connection};

const KWIN: &str = "org.kde.KWin";
const SCRIPTING: &str = "org.kde.kwin.Scripting";
const OBJECT: &str = "/org/rizzydeck/PointerLocator";
/// How many scripts to load at most to get past the numbers of others.
const MAX_SPARES: usize = 16;

/// The D-Bus object that the script calls.
struct Answers(Sender<String>);

#[zbus::interface(name = "org.rizzydeck.PointerLocator")]
impl Answers {
    /// Text, because KWin guesses the D-Bus types of numbers.
    fn pointer(&self, position: String) {
        let _ = self.0.try_send(position);
    }
}

pub struct Kwin {
    connection: Connection,
    answers: Receiver<String>,
    script: PathBuf,
    name: String,
}

impl Kwin {
    pub fn connect() -> zbus::Result<Self> {
        let (sender, answers) = flume::bounded(1);
        let connection = connection::Builder::session()?
            .method_timeout(Duration::from_secs(1))
            .serve_at(OBJECT, Answers(sender))?
            .build()?;
        let service = connection
            .unique_name()
            .ok_or_else(|| zbus::Error::Failure("the D-Bus session gave no name".into()))?
            .to_string();
        let directory = std::env::var_os("XDG_RUNTIME_DIR")
            .map_or_else(std::env::temp_dir, PathBuf::from)
            .join("rizzy-deck");
        // One file per connection, so that two of these do not disturb each other.
        let name = format!(
            "rizzy-deck-pointer-{}{}",
            std::process::id(),
            service.replace([':', '.'], "-")
        );
        let script = directory.join(format!("{name}.js"));
        std::fs::create_dir_all(&directory)?;
        std::fs::write(&script, script_for(&service))?;
        Ok(Self {
            connection,
            answers,
            script,
            name,
        })
    }

    pub fn locate(&self) -> zbus::Result<Point> {
        self.answers.drain();
        let mut spares = Vec::new();
        let loaded = self.load(&mut spares);
        let answer = loaded.and_then(|number| {
            // Its number is known now, so the ones before it may go.
            self.connection.call_method(
                Some(KWIN),
                format!("/Scripting/Script{number}"),
                Some("org.kde.kwin.Script"),
                "run",
                &(),
            )?;
            (self.answers.recv_timeout(ANSWER_WITHIN))
                .map_err(|_| zbus::Error::Failure("the script did not answer".into()))
        });
        self.unload(&self.name)?;
        for spare in spares {
            self.unload(&spare)?;
        }
        let answer = answer?;
        parse_position(&answer)
            .ok_or_else(|| zbus::Error::Failure(format!("{answer:?} is no position")))
    }

    /// Loads the script and returns its number, under which it can be started.
    ///
    /// KWin numbers a script by how many there are. After a script that is not the last has been
    /// unloaded, the next number belongs to one that is still there, and starting it would start
    /// that one. More scripts then take up numbers until one is free. deck-input does the same.
    fn load(&self, spares: &mut Vec<String>) -> zbus::Result<i32> {
        for attempt in 0..MAX_SPARES {
            let taken = self.taken()?;
            let number = self.load_as(&self.name)?;
            if number >= 0 && !taken.contains(&number) {
                return Ok(number);
            }
            self.unload(&self.name)?;
            let spare = format!("{}-spare{attempt}", self.name);
            self.load_as(&spare)?;
            spares.push(spare);
        }
        Err(zbus::Error::Failure("KWin did not load the script".into()))
    }

    fn load_as(&self, name: &str) -> zbus::Result<i32> {
        let arguments = (self.script.to_string_lossy(), name);
        let reply = self.connection.call_method(
            Some(KWIN),
            "/Scripting",
            Some(SCRIPTING),
            "loadScript",
            &arguments,
        )?;
        reply.body().deserialize()
    }

    fn unload(&self, name: &str) -> zbus::Result<()> {
        self.connection
            .call_method(
                Some(KWIN),
                "/Scripting",
                Some(SCRIPTING),
                "unloadScript",
                &(name,),
            )
            .map(drop)
    }

    /// The numbers of the scripts there are.
    fn taken(&self) -> zbus::Result<Vec<i32>> {
        let reply = self.connection.call_method(
            Some(KWIN),
            "/Scripting",
            Some("org.freedesktop.DBus.Introspectable"),
            "Introspect",
            &(),
        )?;
        let text: String = reply.body().deserialize()?;
        Ok(script_numbers(&text))
    }
}

impl Drop for Kwin {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.script);
    }
}

fn script_for(service: &str) -> String {
    format!(
        "callDBus({service:?}, {OBJECT:?}, \"org.rizzydeck.PointerLocator\", \"Pointer\", \
         workspace.cursorPos.x + \",\" + workspace.cursorPos.y);\n"
    )
}

fn script_numbers(introspection: &str) -> Vec<i32> {
    introspection
        .split("<node name=\"Script")
        .skip(1)
        .filter_map(|rest| rest.split_once('"')?.0.parse().ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_script_calls_back() {
        assert_eq!(
            script_for(":1.42"),
            "callDBus(\":1.42\", \"/org/rizzydeck/PointerLocator\", \
             \"org.rizzydeck.PointerLocator\", \"Pointer\", \
             workspace.cursorPos.x + \",\" + workspace.cursorPos.y);\n"
        );
    }

    #[test]
    fn the_numbers_of_other_scripts_are_known() {
        let text = r#"<node><node name="Script1"/><node name="Script12"/><node name="Scripts"/>"#;
        assert_eq!(script_numbers(text), [1, 12]);
    }
}
