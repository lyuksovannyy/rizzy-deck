//! What the desktop believes about the buttons of a mouse, and the one way to correct it.
//!
//! The kernel gives an event either to the file that has grabbed the mouse or to every open file.
//! So a second file that never grabs, the witness, gets exactly what the desktop gets. No clock and
//! no guess is needed to tell who saw a button go down.

use super::hardware::MouseDevice;
use super::router::{EV_KEY, EV_SYN, Raw, SYN_DROPPED, SYN_REPORT};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Longer than the kernel takes between noting a button and telling everyone of it, and shorter
/// than any finger.
const SETTLED: Duration = Duration::from_millis(1);

/// Buttons that were down when a mouse was closed, without the desktop having seen them go down.
#[derive(Debug, Default)]
pub struct Hidden(BTreeMap<PathBuf, BTreeSet<u16>>);

impl Hidden {
    pub const fn new() -> Self {
        Self(BTreeMap::new())
    }

    fn set(&mut self, path: &Path, buttons: BTreeSet<u16>) {
        if buttons.is_empty() {
            self.0.remove(path);
        } else {
            self.0.insert(path.to_owned(), buttons);
        }
    }

    fn take(&mut self, path: &Path) -> BTreeSet<u16> {
        self.0.remove(path).unwrap_or_default()
    }
}

/// The desktop's side of one mouse.
pub struct Desk {
    witness: Box<dyn MouseDevice>,
    /// What is down for the desktop.
    seen: BTreeSet<u16>,
    /// Buttons that may or may not be down for it. They stay here until they go up or down while
    /// it looks.
    doubtful: BTreeSet<u16>,
    /// The mouse was grabbed, and it is not known since that the desktop sees all that is down.
    was_taken: bool,
}

impl Desk {
    /// `witness` is a file of its own for the mouse, and `hidden` what the last capture left.
    pub fn new(
        mut witness: Box<dyn MouseDevice>,
        path: &Path,
        hidden: &mut Hidden,
    ) -> io::Result<Self> {
        if let Err(error) = witness.only_buttons() {
            // It reads the motion as well then, for nothing.
            log::debug!("a mouse has no event mask: {error}");
        }
        // Who presses a button without a capture tells the desktop.
        let mut seen = witness.buttons()?;
        let hidden = hidden.take(path);
        let doubtful = &seen & &hidden;
        seen.retain(|button| !doubtful.contains(button));
        Ok(Self {
            witness,
            was_taken: !doubtful.is_empty(),
            seen,
            doubtful,
        })
    }

    /// Says that the mouse is about to be grabbed.
    pub fn take(&mut self) {
        self.was_taken = true;
    }

    /// Learns what the desktop got since the last time, and whether that was anything.
    pub fn follow(&mut self) -> io::Result<bool> {
        let (mut has_dropped, mut is_news) = (false, false);
        // Not forever, if somebody plays the drums on it.
        for _ in 0..64 {
            let events = match self.witness.read() {
                Ok(events) => events,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            };
            for (raw, _) in events {
                is_news |= raw.kind == EV_KEY;
                match (raw.kind, raw.code, raw.value) {
                    (EV_SYN, SYN_DROPPED, _) => has_dropped = true,
                    (EV_KEY, code, 0) => {
                        self.seen.remove(&code);
                        self.doubtful.remove(&code);
                    }
                    (EV_KEY, code, 1) => {
                        self.seen.insert(code);
                        self.doubtful.remove(&code);
                    }
                    _ => {}
                }
            }
        }
        if has_dropped {
            // More than thirty clicks since the last time.
            let down = self.witness.buttons()?;
            if self.was_taken {
                // What is down now may have gone down before or during the grab.
                self.doubtful = down;
                self.seen.clear();
            } else {
                self.seen = down;
                self.doubtful.clear();
            }
        }
        Ok(is_news || has_dropped)
    }

    /// Buttons that the desktop needs to be told about once they go up. An error if that is not
    /// possible, or if nobody knows whether it does.
    pub fn check(&mut self) -> io::Result<()> {
        self.follow()?;
        if !self.doubtful.is_empty() {
            Err(io::Error::other(
                "a button is down that an earlier menu may have taken",
            ))
        } else if !self.witness.is_writable() && !self.seen.is_empty() {
            Err(io::Error::other(
                "a button is down and it cannot be written to",
            ))
        } else {
            Ok(())
        }
    }

    /// Whether a button is down for the desktop that is not in `down`, as far as is known.
    pub fn is_waiting_for(&self, down: &BTreeSet<u16>) -> bool {
        !self.seen.is_subset(down)
    }

    /// Releases for the desktop what is up on the mouse but down for it. Does nothing if there is
    /// no such button, so it does not matter who calls it how often. The mouse must not be grabbed.
    ///
    /// The kernel drops the release of a button that is up, so a press goes first. The desktop
    /// ignores it, as the button is down for it. It would be a click if it were not, so nothing is
    /// ever written for a button that the witness did not see going down.
    pub fn settle(&mut self, on_mouse: impl Fn() -> io::Result<BTreeSet<u16>>) -> io::Result<()> {
        self.follow()?;
        let down = on_mouse()?;
        if self.seen.is_subset(&down) {
            self.was_taken = self.seen != down;
            return Ok(());
        }
        // It may have gone up in this very moment, with the desktop looking.
        std::thread::sleep(SETTLED);
        self.follow()?;
        let on_mouse = on_mouse()?;
        let stuck: Vec<_> = self.seen.difference(&on_mouse).copied().collect();
        for button in stuck {
            for value in [1, 0] {
                let raw = Raw::new(EV_KEY, button, value);
                self.witness
                    .write(&[raw, Raw::new(EV_SYN, SYN_REPORT, 0)])?;
            }
        }
        self.follow()?;
        self.was_taken = !self.hidden(&on_mouse).is_empty();
        Ok(())
    }

    /// Remembers what is down without the desktop knowing, for the next one who opens the mouse.
    pub fn leave(
        &mut self,
        on_mouse: impl Fn() -> io::Result<BTreeSet<u16>>,
        path: &Path,
        hidden: &mut Hidden,
    ) {
        let mut left = BTreeSet::new();
        for _ in 0..16 {
            // An error means that the mouse is gone, and nothing is down on it.
            let down = on_mouse().unwrap_or_default();
            // The two belong together if nothing happened from the last look to this one.
            let is_over = !self.follow().unwrap_or(false);
            left = self.hidden(&down);
            if is_over {
                break;
            }
        }
        hidden.set(path, left);
    }

    /// What is down without the desktop surely knowing.
    pub fn hidden(&self, on_mouse: &BTreeSet<u16>) -> BTreeSet<u16> {
        on_mouse - &self.seen
    }
}

#[cfg(test)]
mod tests {
    use super::super::hardware::Hardware as _;
    use super::super::tests::Kernel;
    use super::*;

    const LEFT: u16 = 0x110;

    /// More happens than the kernel keeps for a file. Without a grab the desktop saw it all; with
    /// one nobody knows, so nothing is written.
    #[test]
    fn lost_events_are_only_doubtful_after_a_grab() {
        let kernel = Kernel::new();
        let mouse = kernel.plug("Mouse");
        let path = Path::new("/fake/event0");
        let witness = kernel.open(path).unwrap();
        let mut desk = Desk::new(witness, path, &mut kernel.hidden().lock()).unwrap();
        let click_a_lot = || {
            for value in [0, 1].repeat(100) {
                kernel.send(mouse, &[Raw::new(EV_KEY, LEFT, value)]);
            }
        };
        let down = || Ok(BTreeSet::from([LEFT]));
        click_a_lot();
        desk.check().unwrap();
        assert_eq!(desk.seen, BTreeSet::from([LEFT]));

        desk.take();
        click_a_lot();
        assert!(desk.check().is_err());
        assert!(desk.seen.is_empty());
        // Still not known, so it stays that way.
        desk.settle(down).unwrap();
        click_a_lot();
        assert!(desk.check().is_err());
        kernel.send(mouse, &[Raw::new(EV_KEY, LEFT, 0)]);
        desk.check().unwrap();
        // Nothing is down that the desktop does not know of: from here on it sees it all again.
        desk.settle(|| Ok(BTreeSet::new())).unwrap();
        click_a_lot();
        desk.check().unwrap();
        assert_eq!(desk.seen, BTreeSet::from([LEFT]));
    }
}
