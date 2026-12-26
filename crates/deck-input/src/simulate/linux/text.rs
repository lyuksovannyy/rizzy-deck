//! Typing text on Linux.
//!
//! uinput and XTEST send keycodes, and the desktop's keyboard layout turns those into characters.
//! So key events alone type "руддщ" instead of "hello" while a Russian layout is active, and no
//! layout has every character. The kernel cannot change the layout, so text goes another way. In
//! the order in which [`TextMethod::Auto`] tries them:
//!
//! | Method | Works on | Characters |
//! |---|---|---|
//! | [`VirtualKeyboard`](TextMethod::VirtualKeyboard) | Sway, Hyprland, other wlroots desktops | all |
//! | [`KwinFakeInput`](TextMethod::KwinFakeInput) | KDE Plasma 6.6 and later | all |
//! | [`X11`](TextMethod::X11) | X11 sessions | all |
//! | [`UsKeys`](TextMethod::UsKeys) | any, while the active layout is US | ASCII |
//! | [`Portal`](TextMethod::Portal), if allowed | KDE Plasma 6.6 and later | all |
//! | | GNOME, older KDE Plasma, while the active layout is US | ASCII |
//! | [`ClipboardPaste`](TextMethod::ClipboardPaste), if allowed | desktops with `ext-data-control-v1` or `wlr-data-control-v1`; not GNOME | all |
//!
//! All of them but the portal were run: the virtual keyboard on Hyprland 0.57, X11 on a separate
//! Xwayland server, and the rest on Plasma 6.8. With a Russian layout active, KWin's protocol and
//! pasting still gave the right text, and US keys refused. See `tests/desktop.rs`.
//!
//! - The virtual keyboard uploads a keymap that has exactly the characters of the text, as `wtype`
//!   does. This does it natively, so `wtype` does not have to be installed.
//! - KWin takes keysyms and makes a temporary keymap itself, since 6.6. KWin 6.5 has the same version
//!   of the protocol but drops characters that the active layout does not have, and says so only in
//!   its log. So this asks KWin for its version. KDE calls the protocol an
//!   implementation detail of Plasma (KDE Connect and the Plasma portal use it), so it may go
//!   away, and KWin hides it from sandboxed applications such as Flatpaks.
//! - The portal hands keysyms to the desktop, which on Plasma before 6.6 and on every GNOME up to
//!   now (read in the source of Mutter 42 to 48 and its main branch) drops what the active layout
//!   does not have, and the application is not told. There, and where the version of KWin cannot be
//!   read, this refuses all but ASCII on a US layout instead of losing text. So GNOME on Wayland
//!   has no way to type other characters.
//! - XTEST lends unused keycodes to the characters, as `xdotool` does. An application that reads its
//!   input more than 100 ms late can see a keycode after it was given to another character, and then
//!   shows a wrong one.
//! - `xdotool` and `ydotool` are not used: the first does what the X11 method does, and the second
//!   only presses US keys, which is what the US keys method does.
//!
//! Limits, whatever the method: applications get single code points, so an emoji made of several
//! arrives in parts and is put together by the application. A few applications (some games, remote
//! desktops, virtual machines) read keycodes instead of characters and show something else. A
//! modifier that the person holds on the real keyboard applies to the text as well, and Caps Lock
//! changes what US keys and X11 type.

use super::us;
use super::x11::X11Typist;
use crate::error::{InputError, Result};
use crate::session::Session;
use crate::simulate::{TextMethod, TextOptions};
use crate::wayland::typing::WaylandTypist;
use crate::{portal::Portal, wayland::clipboard};
use deck_core::keys::Key;
use deck_core::shortcut::Trigger;
use std::collections::HashMap;

/// The keys of the backend that types.
pub(super) trait Keys {
    /// Makes sure that the first press goes out at once.
    fn prepare(&mut self) -> Result<()> {
        Ok(())
    }
    /// Presses or releases a key.
    fn press(&mut self, key: Key, down: bool) -> Result<()>;
}

impl<F: FnMut(Key, bool) -> Result<()>> Keys for F {
    fn press(&mut self, key: Key, down: bool) -> Result<()> {
        self(key, down)
    }
}

/// Picks a way of typing and keeps its connection.
pub(super) struct Typist {
    options: TextOptions,
    session: Session,
    wayland: Option<(TextMethod, WaylandTypist)>,
    x11: Option<X11Typist>,
    portal: Option<Portal>,
    /// Ways that this session does not have, and why.
    missing: HashMap<TextMethod, String>,
}

/// The first KWin that types keysyms which the active layout does not have.
const KWIN_ANY_KEYSYM: (u32, u32) = (6, 6);

/// Fails unless this is a KWin that types every keysym.
fn check_kwin(version: Option<(u32, u32)>) -> Result<()> {
    match version {
        Some(version) if version >= KWIN_ANY_KEYSYM => Ok(()),
        Some((major, minor)) => Err(InputError::unsupported(
            "typing any character through KWin",
            format!("it needs KDE Plasma 6.6 or later, and this is KWin {major}.{minor}"),
        )),
        // Not `Unsupported`, which would be remembered: KWin may just be busy or starting.
        None => Err(InputError::service(
            "KWin",
            "it does not tell its version, and only 6.6 and later type any character",
        )),
    }
}

impl Typist {
    pub fn new(options: TextOptions) -> Self {
        Self {
            options,
            session: Session::from_env(),
            wayland: None,
            x11: None,
            portal: None,
            missing: HashMap::new(),
        }
    }

    pub fn type_text(&mut self, text: &str, keys: &mut dyn Keys) -> Result<()> {
        if self.options.method != TextMethod::Auto {
            let method = self.options.method;
            self.prepare(method, text)?;
            return self.run(method, text, keys);
        }
        let mut tried = Vec::new();
        for method in candidates(&self.session, &self.options) {
            if let Some(reason) = self.missing.get(&method) {
                tried.push(reason.clone());
                continue;
            }
            match self.prepare(method, text) {
                Ok(()) => {
                    log::debug!("typing {} characters with {method:?}", text.chars().count());
                    return self.run(method, text, keys);
                }
                Err(error) => {
                    let reason = error.to_string();
                    log::debug!("cannot type with {method:?}: {reason}");
                    self.remember(method, &error);
                    tried.push(reason);
                }
            }
        }
        if !self.options.allow_portal {
            tried.push("the RemoteDesktop portal is not allowed in the options".into());
        }
        if !self.options.allow_clipboard {
            tried.push("pasting through the clipboard is not allowed in the options".into());
        }
        Err(InputError::NoTextRoute { tried })
    }

    /// Notes that the session does not have a method, so that it is not tried for every text.
    fn remember(&mut self, method: TextMethod, error: &InputError) {
        // Whether US keys and the portal work depends on the text and the layout of the moment too.
        // Other errors may pass, such as a compositor that is just starting.
        if matches!(error, InputError::Unsupported(_))
            && !matches!(method, TextMethod::UsKeys | TextMethod::Portal)
        {
            self.missing.insert(method, error.to_string());
        }
    }

    /// Fails unless the text can be typed with the keys of a US layout and that one is active.
    fn check_us(&self, text: &str) -> Result<()> {
        if let Some(character) = text.chars().find(|c| us::us_key(*c).is_none()) {
            return Err(InputError::unsupported(
                format!("typing {character:?} with US keys"),
                "it is not on a US keyboard",
            ));
        }
        if self.options.assume_us_layout {
            return Ok(());
        }
        let found = match us::active_layout(&self.session) {
            Some(layout) if layout == "us" => return Ok(()),
            Some(layout) => format!("the active layout is {layout}"),
            None => "the desktop does not tell the active layout".into(),
        };
        Err(InputError::unsupported("typing with US keys", found))
    }

    /// Fails if the desktop behind the portal would drop a character of the text.
    fn check_portal(&self, text: &str) -> Result<()> {
        let any = if self.session.is_kde() {
            check_kwin(us::kwin_version())
        } else {
            Err(InputError::unsupported(
                "typing any character through the RemoteDesktop portal",
                "only KDE Plasma 6.6 or later does it",
            ))
        };
        any.or_else(|error| {
            self.check_us(text).map_err(|us| {
                InputError::unsupported(
                    "typing this text through the portal",
                    format!("{error}; {us}"),
                )
            })
        })
    }

    /// Makes sure that a method can type this text, before anything is typed.
    fn prepare(&mut self, method: TextMethod, text: &str) -> Result<()> {
        match method {
            TextMethod::VirtualKeyboard | TextMethod::KwinFakeInput => {
                if !matches!(&self.wayland, Some((open, _)) if *open == method) {
                    let typist = match method {
                        TextMethod::VirtualKeyboard => WaylandTypist::virtual_keyboard()?,
                        _ => {
                            let typist = WaylandTypist::kwin_fake_input()?;
                            check_kwin(us::kwin_version())?;
                            typist
                        }
                    };
                    self.wayland = Some((method, typist));
                }
            }
            TextMethod::X11 => {
                if self.x11.is_none() {
                    self.x11 = Some(X11Typist::open()?);
                }
            }
            TextMethod::UsKeys => self.check_us(text)?,
            TextMethod::Portal => {
                self.check_portal(text)?;
                if self.portal.is_none() {
                    self.portal = Some(Portal::open(self.options.portal_token_file.clone())?);
                }
            }
            TextMethod::ClipboardPaste => clipboard::check()?,
            TextMethod::Auto => {}
        }
        Ok(())
    }

    fn run(&mut self, method: TextMethod, text: &str, keys: &mut dyn Keys) -> Result<()> {
        let delay = self.options.char_delay;
        let result = match method {
            TextMethod::VirtualKeyboard | TextMethod::KwinFakeInput => match &mut self.wayland {
                Some((_, typist)) => typist.type_text(text, delay),
                None => Ok(()),
            },
            TextMethod::X11 => match &mut self.x11 {
                Some(typist) => typist.type_text(text, delay),
                None => Ok(()),
            },
            TextMethod::Portal => match &mut self.portal {
                Some(portal) => portal.type_text(text, delay),
                None => Ok(()),
            },
            TextMethod::UsKeys => us::type_text(text, delay, keys),
            TextMethod::ClipboardPaste => {
                let shortcut = self.options.paste_shortcut;
                // Not while the text is on the clipboard, where it only has a certain time.
                keys.prepare()?;
                clipboard::paste(text, self.options.paste_timeout, || {
                    press_shortcut(shortcut, keys)
                })
            }
            TextMethod::Auto => Ok(()),
        };
        if result.is_err() {
            // The connection may be broken; the next text opens a new one, maybe to a compositor
            // that was updated.
            self.missing.clear();
            self.wayland = None;
            self.x11 = None;
            self.portal = None;
        }
        result
    }
}

fn press_shortcut(shortcut: deck_core::shortcut::Shortcut, keys: &mut dyn Keys) -> Result<()> {
    let Trigger::Key(key) = shortcut.trigger else {
        return Err(InputError::service(
            "clipboard",
            format!("the paste shortcut {shortcut} has no key"),
        ));
    };
    let sequence: Vec<Key> = shortcut.modifiers.keys().chain([key]).collect();
    let mut result = Ok(());
    let mut down = 0;
    for key in &sequence {
        result = keys.press(*key, true);
        if result.is_err() {
            break;
        }
        down += 1;
    }
    std::thread::sleep(std::time::Duration::from_millis(10));
    for key in sequence[..down].iter().rev() {
        result = result.and(keys.press(*key, false));
    }
    result
}

/// The methods to try in this session, best first.
fn candidates(session: &Session, options: &TextOptions) -> Vec<TextMethod> {
    let mut list = Vec::new();
    if session.wayland {
        list.extend([TextMethod::VirtualKeyboard, TextMethod::KwinFakeInput]);
    } else if session.x_display {
        list.push(TextMethod::X11);
    }
    list.push(TextMethod::UsKeys);
    if options.allow_portal {
        list.push(TextMethod::Portal);
    }
    if options.allow_clipboard && session.wayland {
        list.push(TextMethod::ClipboardPaste);
    }
    list
}

/// The X11 keysym for a character. Enter and Tab have their own.
pub(crate) fn keysym(character: char) -> u32 {
    match character {
        '\n' => 0xff0d,
        '\t' => 0xff09,
        // Latin-1 keysyms are the code points; the rest has a flag in front.
        ' '..='~' | '\u{a0}'..='\u{ff}' => u32::from(character),
        _ => 0x0100_0000 | u32::from(character),
    }
}

/// Splits text so that no part has more than `limit` different characters.
pub(crate) fn batches(text: &str, limit: usize) -> Vec<(Vec<char>, &str)> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut distinct: Vec<char> = Vec::new();
    for (index, character) in text.char_indices() {
        if distinct.contains(&character) {
            continue;
        }
        if distinct.len() == limit {
            parts.push((std::mem::take(&mut distinct), &text[start..index]));
            start = index;
        }
        distinct.push(character);
    }
    if !distinct.is_empty() {
        parts.push((distinct, &text[start..]));
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::session;

    #[test]
    fn keysyms_follow_the_x11_rules() {
        assert_eq!(keysym('a'), 0x61);
        assert_eq!(keysym('é'), 0xe9);
        assert_eq!(keysym('П'), 0x0100_041f);
        assert_eq!(keysym('😀'), 0x0101_f600);
        assert_eq!(keysym('\n'), 0xff0d);
        assert_eq!(keysym('\t'), 0xff09);
    }

    #[test]
    fn batches_cover_the_text() {
        let text = "aabbccdda";
        let parts = batches(text, 2);
        let joined: String = parts.iter().map(|(_, part)| *part).collect();
        assert_eq!(joined, text);
        assert_eq!(
            parts,
            [
                (vec!['a', 'b'], "aabb"),
                (vec!['c', 'd'], "ccdd"),
                (vec!['a'], "a")
            ]
        );
        assert!(batches("", 5).is_empty());
        assert_eq!(batches("привет", 100).len(), 1);
    }

    #[test]
    fn intrusive_methods_need_permission() {
        let kde = session(&[("WAYLAND_DISPLAY", "wayland-0"), ("DISPLAY", ":0")]);
        let mut options = TextOptions::default();
        assert_eq!(
            candidates(&kde, &options),
            [
                TextMethod::VirtualKeyboard,
                TextMethod::KwinFakeInput,
                TextMethod::UsKeys
            ]
        );
        options.allow_clipboard = true;
        options.allow_portal = true;
        assert_eq!(
            candidates(&kde, &options)[3..],
            [TextMethod::Portal, TextMethod::ClipboardPaste]
        );
        let x11 = session(&[("DISPLAY", ":0")]);
        assert_eq!(candidates(&x11, &options)[0], TextMethod::X11);
    }

    #[test]
    fn only_what_the_session_lacks_is_remembered() {
        let mut typist = Typist::new(TextOptions::default());
        let method = TextMethod::KwinFakeInput;
        typist.remember(method, &InputError::service("the compositor", "refused"));
        let error = std::io::Error::from(std::io::ErrorKind::ConnectionRefused);
        typist.remember(method, &InputError::os("connecting", error));
        assert!(typist.missing.is_empty(), "{:?}", typist.missing);
        let lacking = InputError::unsupported("the protocol", "it is not there");
        typist.remember(TextMethod::UsKeys, &lacking);
        typist.remember(TextMethod::Portal, &lacking);
        assert!(typist.missing.is_empty(), "{:?}", typist.missing);
        typist.remember(method, &lacking);
        assert!(typist.missing.contains_key(&method));
        // Something broke, so the compositor may be another one next time.
        typist.options.method = TextMethod::UsKeys;
        typist.options.assume_us_layout = true;
        let failed = typist.type_text("a", &mut |_, _| {
            Err(InputError::service("the test", "asked to fail"))
        });
        assert!(failed.is_err());
        assert!(typist.missing.is_empty());
    }

    #[test]
    fn desktops_that_drop_characters_are_refused() {
        assert!(check_kwin(Some((6, 6))).is_ok());
        assert!(check_kwin(Some((7, 0))).is_ok());
        for version in [(6, 5), (5, 27)] {
            let error = check_kwin(Some(version)).unwrap_err();
            assert!(matches!(error, InputError::Unsupported(_)), "{error}");
        }
        // It may answer next time, so this must not be remembered.
        let error = check_kwin(None).unwrap_err();
        assert!(matches!(error, InputError::Service { .. }), "{error}");
        // GNOME gets the text only if it is ASCII on a US layout.
        let mut typist = Typist::new(TextOptions {
            assume_us_layout: true,
            ..TextOptions::default()
        });
        typist.session = session(&[
            ("WAYLAND_DISPLAY", "wayland-0"),
            ("XDG_CURRENT_DESKTOP", "GNOME"),
        ]);
        assert!(typist.check_portal("Hello!").is_ok());
        let error = typist.check_portal("Привет").unwrap_err();
        assert!(matches!(error, InputError::Unsupported(_)), "{error}");
    }

    #[test]
    fn paste_shortcut_is_pressed_in_order() {
        let mut events = Vec::new();
        press_shortcut("Ctrl+Shift+V".parse().unwrap(), &mut |key, down| {
            events.push((key, down));
            Ok(())
        })
        .unwrap();
        assert_eq!(events.len(), 6);
        assert_eq!(events[2], (Key::V, true));
        assert_eq!(events[3], (Key::V, false));
        assert_eq!(events[0].0, events[5].0);
    }
}
