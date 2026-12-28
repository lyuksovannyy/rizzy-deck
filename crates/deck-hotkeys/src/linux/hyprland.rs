//! The keys of our shortcuts in Hyprland, which the user assigns in its configuration:
//! `bind = , F13, global, <app id>:<shortcut id>`.
//!
//! Its portal does not tell them, nor when they change, so they are asked for over Hyprland's own
//! socket. Not run on Hyprland yet.
//!
//! Whether a bind ignores the modifiers (`ignore_mods`) is for the user to write there, and Hyprland does
//! not tell which binds do. So each is taken to run with more modifiers as well: this is only about keys
//! that the deck presses. With a configuration in Lua the answer does not even name our shortcuts, and
//! their keys are not known.

use super::layout::Layout;
use deck_core::injected::{InForce, Keys, OwnInput, Source};
use deck_core::keys::{Key, Modifiers};
use deck_core::shortcut::Shortcut;
use parking_lot::Mutex;
use serde::Deserialize;
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// How old the answer may be when the deck presses a key.
const FRESH: Duration = Duration::from_secs(5);
const PATIENCE: Duration = Duration::from_millis(250);

/// A line of "hyprctl binds -j", as far as it matters.
#[derive(Debug, Deserialize)]
struct Bind {
    #[serde(default)]
    modmask: u32,
    #[serde(default)]
    key: String,
    /// Counted as X11 does. 0 if the bind names the key.
    #[serde(default)]
    keycode: i64,
    #[serde(default)]
    dispatcher: String,
    #[serde(default)]
    arg: String,
}

#[derive(Default)]
struct State {
    app_id: String,
    /// The tokens and ids of our shortcuts.
    shortcuts: Vec<(u64, String)>,
    layout: Layout,
    asked_at: Option<Instant>,
}

pub(super) struct Hyprland {
    socket: PathBuf,
    own: OwnInput,
    state: Mutex<State>,
}

impl Hyprland {
    /// `None` if this is another desktop.
    pub fn of_session(own: &OwnInput) -> Option<Self> {
        let var = |name| std::env::var_os(name).filter(|value| !value.is_empty());
        let instance = var("HYPRLAND_INSTANCE_SIGNATURE")?;
        let folder = PathBuf::from(var("XDG_RUNTIME_DIR")?).join("hypr");
        Some(Self::at(folder.join(instance).join(".socket.sock"), own))
    }

    fn at(socket: PathBuf, own: &OwnInput) -> Self {
        Self {
            socket,
            own: own.clone(),
            state: Mutex::default(),
        }
    }

    /// Takes over which shortcuts there are.
    pub fn follow(&self, app_id: &str, shortcuts: Vec<(u64, String)>, layout: &Layout) {
        let mut state = self.state.lock();
        *state = State {
            app_id: app_id.to_owned(),
            shortcuts,
            layout: layout.clone(),
            asked_at: None,
        };
        self.look(&mut state);
    }

    /// Asks again, unless that was a moment ago.
    pub fn refresh(&self) {
        let mut state = self.state.lock();
        let is_old = state.asked_at.is_none_or(|at| at.elapsed() >= FRESH);
        if is_old && !state.shortcuts.is_empty() {
            self.look(&mut state);
        }
    }

    fn look(&self, state: &mut State) {
        state.asked_at = Some(Instant::now());
        let binds = self.ask().unwrap_or_else(|error| {
            log::debug!("Hyprland does not tell its binds: {error}");
            Vec::new()
        });
        let shortcuts = state.shortcuts.iter();
        let in_force = shortcuts.map(|(token, id)| InForce {
            token: *token,
            keys: keys_of(&binds, &format!("{}:{id}", state.app_id), &state.layout),
        });
        self.own.set_in_force(Source::Portal, in_force.collect());
    }

    fn ask(&self) -> io::Result<Vec<Bind>> {
        let mut socket = UnixStream::connect(&self.socket)?;
        socket.set_read_timeout(Some(PATIENCE))?;
        socket.set_write_timeout(Some(PATIENCE))?;
        socket.write_all(b"j/binds")?;
        let mut answer = Vec::new();
        socket.read_to_end(&mut answer)?;
        serde_json::from_slice(&answer).map_err(io::Error::other)
    }
}

/// The keys that run the shortcut with this full name. Unknown if none is found: it may be bound in a
/// way that this does not see.
fn keys_of(binds: &[Bind], name: &str, layout: &Layout) -> Keys {
    let ours = binds
        .iter()
        .filter(|bind| bind.dispatcher == "global" && bind.arg.trim() == name);
    let keys: Option<Vec<Vec<Shortcut>>> = ours.map(|bind| shortcuts_of(bind, layout)).collect();
    match keys {
        Some(keys) if !keys.is_empty() => Keys::Known(keys.concat()),
        _ => Keys::Unknown,
    }
}

/// The keys of a bind: every key that has the name. `None` if none is known.
fn shortcuts_of(bind: &Bind, layout: &Layout) -> Option<Vec<Shortcut>> {
    let keys = match u16::try_from(bind.keycode) {
        Ok(code @ 9..) => vec![Key::from_evdev(code - 8)?],
        _ => layout.keys_named(&bind.key),
    };
    // The bits of X11.
    let has = |bit| bind.modmask & bit != 0;
    let modifiers = Modifiers::new(has(4), has(1), has(8), has(64));
    let keys = keys.into_iter().map(|key| Shortcut::new(modifiers, key));
    let keys = keys.flat_map(|keys| std::iter::once(keys).chain(keys.with_more_modifiers()));
    Some(keys.collect()).filter(|keys: &Vec<_>| !keys.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    const BINDS: &str = r#"[
        {"locked":false,"modmask":0,"key":"F13","keycode":0,"dispatcher":"global","arg":"app:macros:a"},
        {"modmask":69,"key":"","keycode":38,"dispatcher":"global","arg":"app:macros:a"},
        {"modmask":64,"key":"Q","keycode":0,"dispatcher":"exec","arg":"app:macros:b"},
        {"modmask":0,"key":"mouse:272","keycode":0,"dispatcher":"global","arg":"app:macros:c"}
    ]"#;

    #[test]
    fn finds_the_keys_of_our_shortcuts() {
        let binds: Vec<Bind> = serde_json::from_str(BINDS).unwrap();
        let keys = |name: &str| keys_of(&binds, name, &Layout::default());
        let [f13, letter] = ["F13", "Ctrl+Shift+Meta+A"].map(|keys| keys.parse().unwrap());
        let Keys::Known(known) = keys("app:macros:a") else {
            panic!("they are known");
        };
        // The answer does not say whether the bind ignores the modifiers.
        assert!(known.len() == 17 && known[0] == f13 && known[16] == letter);
        assert_eq!(known[1..16], f13.with_more_modifiers());
        assert_eq!(keys("app:macros:b"), Keys::Unknown, "it starts a program");
        assert_eq!(keys("app:macros:c"), Keys::Unknown);
    }

    #[test]
    fn asks_over_the_socket() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("socket");
        let listener = UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let (mut client, _) = listener.accept().unwrap();
            let mut question = [0; 7];
            client.read_exact(&mut question).unwrap();
            assert_eq!(&question, b"j/binds");
            client.write_all(BINDS.as_bytes()).unwrap();
        });
        let own = OwnInput::default();
        let hyprland = Hyprland::at(path, &own);
        hyprland.follow("app", vec![(1, "macros:a".into())], &Layout::default());
        server.join().unwrap();
        assert!(own.could_run(Key::F13) && !own.could_run(Key::B));
        // Nobody answers a second time, and the answer is still fresh.
        hyprland.refresh();
        assert!(!own.could_run(Key::B));
        // Without an answer, any key may be it.
        hyprland.follow("app", vec![(1, "macros:a".into())], &Layout::default());
        assert!(own.could_run(Key::B));
    }
}
