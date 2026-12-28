//! Fixing a text that was typed in the wrong keyboard layout, and switching the layout.
//!
//! What was just typed comes from the [reader](super::Typing), if the user has switched it on. It is
//! deleted and typed again, without the clipboard. Otherwise the selected text is copied, and what was
//! meant is pasted over it.
//!
//! It runs on the thread that delivers, so that it never meets another paste. The clipboard is
//! [borrowed](Borrowed) for it: however it ends, what was there before comes back. The copies are kept
//! out of the clipboard history.
//!
//! No text, and nothing about one, is logged or in a notice.

use super::deliver::{AFTER_PASTE, Courier, Job, LET_GO, MANAGER_PAUSE, PASTE_TIMEOUT, post};
use super::input::{HAND_OVER, LOOK as LOOK_AT_FOCUS, LOOKS};
use super::layouts::Fixing;
use super::state::lock;
use super::{
    ClipboardSettings, Input, LayoutSettings, Level, Notice, Request, Services, Typed, sentence,
};
use deck_clipboard::backend::{Backend, Current, PutId};
use deck_clipboard::content::Content;
use deck_clipboard::{ClipboardError, SkipNext, Skipped};
use deck_core::apps::is_on;
use deck_core::keys::{Key, Modifiers};
use deck_core::platform::Platform;
use deck_core::shortcut::Shortcut;
use deck_input::{FocusedWindow, InputError, WindowKey};
use deck_layout::{Verdict, choose};
use deck_palette::item::FixedText;
use deck_palette::providers::layout::{Layouts as Known, MAX_CHARS};
use deck_typing::{Fix, Outcome, Partly, Setup, Unchanged};
use gpui_kit::App;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long an application may take to copy after the copy shortcut. If nothing was copied by then,
/// nothing is selected.
const COPY_TIMEOUT: Duration = Duration::from_millis(500);
/// How long after that a copy of a slow application is still taken for the one that was asked for.
const LATE: Duration = Duration::from_secs(2);
/// How long a copy is kept out of the history, if the fix takes so long.
const UNRECORDED: Duration = COPY_TIMEOUT.saturating_add(LATE);
/// How often to look for a late copy.
const LOOK_LATE: Duration = Duration::from_millis(10);
/// How long a key of ours that was just let go of may still count as held.
const OURS_HELD: Duration = Duration::from_millis(100);
/// How often to look whether something has happened.
const LOOK: Duration = Duration::from_millis(5);
/// How long the clipboard has to rest before it is read, as some applications fill it in steps.
const REST: Duration = Duration::from_millis(20);
/// How long after a copy another one belongs to it.
const SAME_COPY: Duration = Duration::from_millis(100);
/// How long to wait where the system does not say which modifiers are held.
pub(super) const BLIND_PAUSE: Duration = Duration::from_millis(150);

/// The tag of the notices, so that a new one takes the place of the last.
pub(super) const TAG: &str = "keyboard-layout";

const COPIED: &str = "Copied, not pasted";

/// A text for the view of the palette, and where it is from.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct TextToFix {
    pub(crate) text: String,
    pub(crate) origin: Origin,
}

/// Where a text is from, which decides what can be done with the fixed one.
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) enum Origin {
    /// The user typed or pasted it into the view.
    #[default]
    View,
    /// It is selected in another window.
    Selection(Selection),
    /// It is selected in a terminal, where nothing can be pasted over it.
    Terminal,
}

/// A text that is selected in a window.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Selection {
    window: Target,
    text: String,
}

/// The window that a text is fixed in.
#[derive(Clone, PartialEq, Eq)]
struct Target {
    key: WindowKey,
    /// Its title, where the system does not tell the windows of an application apart.
    title: Option<String>,
}

impl Target {
    /// `None` if it is not known whose window it is.
    fn of(window: &FocusedWindow) -> Option<Self> {
        Some(Self {
            key: window.key()?,
            title: window.id.is_none().then(|| window.title.clone()),
        })
    }

    /// Whether it has the keyboard.
    fn is_focused(&self, input: &Input) -> bool {
        let window = input.focused_window().ok().flatten();
        window.as_ref().and_then(Self::of).as_ref() == Some(self)
    }
}

impl From<String> for TextToFix {
    fn from(text: String) -> Self {
        let origin = Origin::View;
        Self { text, origin }
    }
}

/// Without the text.
impl std::fmt::Debug for TextToFix {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TextToFix")
    }
}

/// Fixes what was just typed in the window that has the keyboard, or else what is selected there. Takes a
/// moment at most. While a fix runs or waits, another one is not begun.
pub(crate) fn fix_layout(cx: &mut App) {
    let services = Services::global(cx);
    let Some(fixing) = services.layouts.begin() else {
        log::debug!("a keyboard layout is being fixed already");
        return;
    };
    // Now, as anything else of ours that presses a key would make the reader forget it.
    let typed = services.typing.begin(&services.shortcuts);
    if let Err(error) = post(cx).map(|post| post.send(Job::Fix(fixing, typed))) {
        (Services::global(cx).notify).error("Nothing was changed", error);
    }
}

/// Puts a fixed text in the place of the selection that the user was asked about, once our own window
/// has given the keyboard back.
pub(crate) fn replace_selection(selection: Selection, fixed: FixedText, cx: &mut App) {
    let job = Job::Replace(selection, fixed);
    if let Err(error) = post(cx).map(|post| post.send(job)) {
        (Services::global(cx).notify).error("Nothing was changed", error);
    }
}

/// Why a text was not fixed.
#[derive(Debug, PartialEq, Eq)]
enum Refusal {
    /// Nothing was typed and nothing is selected.
    NothingHere,
    NothingSelected,
    /// One line with its end was copied, which many editors do where nothing is selected.
    WholeLine,
    NothingToFix,
    OneLayout,
    KeysHeld,
    /// Another window has the keyboard now.
    Moved,
    /// Somebody has copied something meanwhile.
    Copied,
    /// The clipboard could not be brought back.
    NotWhole,
    /// The application is on a list, or marked the text as a secret.
    LeftAlone,
    /// The window covers the whole screen.
    FullScreen,
    /// It is not known which window has the keyboard.
    UnknownWindow,
    /// A terminal, where the selection cannot be read.
    Terminal,
    TooLong,
    /// Something happened between the shortcut and the first key.
    Meanwhile,
    /// Typing the text again would run a shortcut of ours.
    RunsShortcut,
    /// No application can switch the layout here.
    SwitchByHand,
    /// It stopped in the middle, for this reason.
    Partly(String),
    /// The selection cannot be read here at all.
    NoClipboard(String),
    /// Something that the fix needs does not work.
    Failed(String),
}

impl Refusal {
    /// What to tell the user; `None` where a notice would be in the way.
    fn notice(&self) -> Option<Notice> {
        const UNCHANGED: &str = "Nothing was changed";
        let (level, title, body) = match self {
            Self::NothingHere => (
                Level::Info,
                "Nothing to fix here",
                "Type a word and press the shortcut right after it, or select the text first."
                    .to_owned(),
            ),
            Self::Partly(why) => (
                Level::Warning,
                "The text was only partly replaced",
                format!(
                    "{} Go back to the end of the text and press the shortcut again within a \
                     minute: the rest is typed.",
                    sentence(why)
                ),
            ),
            Self::NothingSelected => (
                Level::Info,
                "Nothing is selected",
                "Select the text that was typed in the wrong layout, then press the shortcut \
                 again."
                    .to_owned(),
            ),
            Self::WholeLine => (
                Level::Info,
                "Nothing is selected",
                "Select the text that was typed in the wrong layout, without the end of the line, \
                 then press the shortcut again."
                    .to_owned(),
            ),
            Self::NothingToFix => (
                Level::Info,
                "Nothing to fix",
                "This text is the same in all your keyboard layouts.".to_owned(),
            ),
            Self::OneLayout => (
                Level::Warning,
                "Only one keyboard layout is set up",
                "Add another one in the system settings.".to_owned(),
            ),
            Self::TooLong => (
                Level::Warning,
                "The text is too long",
                "Up to 10,000 characters can be fixed at once.".to_owned(),
            ),
            Self::FullScreen => return None,
            other => (Level::Warning, UNCHANGED, other.reason()),
        };
        Some(Notice::new(level, title, body).with_tag(TAG))
    }

    /// The reason in a sentence.
    fn reason(&self) -> String {
        match self {
            Self::KeysHeld => "Let go of all keys and press the shortcut again.",
            Self::Moved => "Another window has the keyboard now.",
            Self::Meanwhile => "Something was typed or clicked meanwhile.",
            Self::RunsShortcut => {
                "Typing this again would run one of your shortcuts. Select the text and press the \
                 shortcut."
            }
            Self::SwitchByHand => "Switch the layout yourself, then press the shortcut again.",
            Self::Copied => "Something else was copied just now. Press the shortcut again.",
            Self::NotWhole => {
                "What is on the clipboard cannot be copied whole, and fixing the text would lose it."
            }
            Self::LeftAlone => {
                "This app is on the list of apps to leave alone, or marked the text as a secret."
            }
            Self::UnknownWindow => {
                "This desktop does not tell which app has the keyboard. Use \u{201c}Fix Keyboard \
                 Layout of a Text\u{2026}\u{201d} in the palette."
            }
            Self::Terminal => {
                "The copy shortcut can stop a program in a terminal. Copy the text and use \
                 \u{201c}Fix Keyboard Layout of a Text\u{2026}\u{201d} in the palette."
            }
            Self::NoClipboard(why) => {
                return format!(
                    "{} Copy the text and use \u{201c}Fix Keyboard Layout of a Text\u{2026}\u{201d} \
                     in the palette.",
                    sentence(why)
                );
            }
            Self::Failed(why) => return sentence(why),
            Self::Partly(_)
            | Self::NothingHere
            | Self::NothingSelected
            | Self::WholeLine
            | Self::NothingToFix
            | Self::OneLayout
            | Self::FullScreen
            | Self::TooLong => "",
        }
        .to_owned()
    }
}

/// The clipboard while something of ours is on it, or what an application copied for us. When this is
/// dropped, what was there before comes back, unless somebody has copied something else.
struct Borrowed<'a> {
    courier: &'a Courier,
    backend: &'a dyn Backend,
    old: Current,
    holds: Holds,
}

/// What is on a borrowed clipboard.
enum Holds {
    /// What was copied for us then, with the [count of copies](Backend::changes) after that.
    Copied(Instant, u64),
    /// What we put there.
    Put(PutId),
}

impl Drop for Borrowed<'_> {
    fn drop(&mut self) {
        let is_ours = match self.holds {
            // So soon after it nobody else has copied: the application has only gone on with it.
            Holds::Copied(at, changes) => {
                at.elapsed() < SAME_COPY || self.backend.changes() == changes
            }
            Holds::Put(put) => self.backend.has(put),
        };
        if is_ours {
            self.courier.bring_back(self.backend, &self.old);
        }
    }
}

/// What an application may still copy because we asked for it, after nobody waits for it any more.
pub(super) struct LateCopy {
    backend: Arc<dyn Backend>,
    old: Current,
    /// The [count of copies](Backend::changes) before.
    before: u64,
    _unrecorded: SkipNext,
}

impl Courier {
    /// Brings the old clipboard back if an application copies only now what it was asked for. Call it
    /// after every fix. It waits for a moment, but not if `is_needed` says that there is something else
    /// to do, and not once the user presses a modifier: what is copied after that is theirs.
    pub(super) fn wait_for_late_copy(&self, is_needed: impl Fn() -> bool) {
        let Some(late) = lock(&self.late).take() else {
            return;
        };
        let until = Instant::now() + LATE;
        // Our own keys can count for a moment longer.
        let ours = Instant::now() + OURS_HELD;
        let has_copied = || late.backend.changes() != late.before;
        while !has_copied() {
            let is_held =
                matches!(self.input.held_modifiers(), Ok(Some(held)) if held != Modifiers::NONE);
            if Instant::now() >= until || is_needed() || (is_held && Instant::now() > ours) {
                return;
            }
            std::thread::sleep(LOOK_LATE);
        }
        log::debug!("an application copied late, so the old clipboard is put back");
        let mut last = late.backend.changes();
        let rest = Instant::now() + SAME_COPY;
        loop {
            std::thread::sleep(REST);
            let now = late.backend.changes();
            if now == last || Instant::now() >= rest {
                break;
            }
            last = now;
        }
        self.bring_back(&*late.backend, &late.old);
    }

    /// Fixes what was just typed, or else the selected text, or tells the user why not.
    pub(super) fn fix(&self, fixing: Fixing, typed: Typed) {
        let fixed = match typed {
            Typed::Fix {
                fix,
                window,
                is_from_popup,
            } => self.fix_typed(*fix, &window, is_from_popup),
            Typed::Nothing => self.fix_selection().map_err(|refusal| match refusal {
                Refusal::NothingSelected | Refusal::WholeLine => Refusal::NothingHere,
                other => other,
            }),
            Typed::NeedsSetup(missing) => {
                self.tell_setup(missing.as_ref());
                self.fix_selection()
            }
            Typed::Off => self.fix_selection(),
            Typed::Busy => Ok(()),
        };
        if let Err(refusal) = fixed {
            log::debug!("no keyboard layout was fixed");
            if let Some(notice) = refusal.notice() {
                self.notify.show(notice);
            }
        }
        drop(fixing);
    }

    /// Once in a run, as the shortcut goes on with the selection.
    fn tell_setup(&self, missing: Option<&Setup>) {
        const TITLE: &str = "Fixing what you just typed is not set up";
        let body = format!(
            "{} The settings say what to do, under Keyboard layout fixing. Until then the shortcut \
             fixes the selected text.",
            missing.map_or("A step is missing.", Setup::heading)
        );
        self.tell_once(TITLE, Notice::new(Level::Warning, TITLE, body));
    }

    /// Deletes what was just typed and types it again in the right layout.
    fn fix_typed(&self, fix: Fix, key: &WindowKey, is_from_popup: bool) -> Result<(), Refusal> {
        if is_from_popup {
            // Some desktops have a layout for each window, so ours has to be gone before the switch.
            std::thread::sleep(HAND_OVER);
        }
        let mut looks = 0;
        let window = loop {
            let window = self.input.focused_window().ok().flatten();
            if let Some(window) = window.filter(|it| it.key().as_ref() == Some(key)) {
                break window;
            }
            looks += 1;
            if !is_from_popup || looks > LOOKS {
                return Err(Refusal::Meanwhile);
            }
            std::thread::sleep(LOOK_AT_FOCUS);
        };
        self.may_fix(&window)?;
        let known = self.layouts.read();
        let known = known.map_err(|error| Refusal::Failed(error.to_string()))?;
        let fix = fix.with_context(known.context);
        let (input, key) = (self.input.clone(), key.clone());
        let outcome = self.input.simulate_fix(move |simulator| {
            fix.run(simulator, &mut || {
                let window = input.focused_window().ok().flatten();
                window.and_then(|it| it.key()).as_ref() == Some(&key)
            })
        });
        let failed = |error: &dyn std::fmt::Display| Refusal::Failed(error.to_string());
        Err(match outcome.map_err(|error| failed(&error))? {
            Outcome::Fixed { layout } => {
                self.layouts.note_target(layout);
                return Ok(());
            }
            Outcome::Unchanged(why) => match why {
                Unchanged::SameInAllLayouts => Refusal::NothingToFix,
                Unchanged::OnlyOneLayout => Refusal::OneLayout,
                Unchanged::KeysHeld => Refusal::KeysHeld,
                Unchanged::Meanwhile => Refusal::Meanwhile,
                Unchanged::RunsShortcut => Refusal::RunsShortcut,
                Unchanged::NotSwitched(InputError::Unsupported(_)) => Refusal::SwitchByHand,
                Unchanged::NotSwitched(error) | Unchanged::KeysRefused(error) => failed(&error),
            },
            Outcome::Partly(why) => Refusal::Partly(match why {
                Partly::OtherWindow => "Another window took the keyboard.".to_owned(),
                Partly::KeyHeld => "Another key was held.".to_owned(),
                Partly::Moved => "You clicked, moved the cursor or used a shortcut.".to_owned(),
                Partly::LayoutSwitched => "The keyboard layout was switched.".to_owned(),
                Partly::KeysRefused(error) => format!("The keys could not be pressed: {error}."),
            }),
        })
    }

    fn fix_selection(&self) -> Result<(), Refusal> {
        let (window, target) = self.target()?;
        let known = self.layouts.read();
        let known = known.map_err(|error| Refusal::Failed(error.to_string()))?;
        if !known.has_choice() {
            return Err(Refusal::OneLayout);
        }
        let backend = self.clipboard.backend();
        let backend = backend.map_err(|error| Refusal::NoClipboard(error.to_string()))?;
        if super::deliver::stops_programs(&window) {
            return self.fix_in_terminal(&*backend, &known);
        }
        let (borrowed, text) = self.copy_selection(&backend, &target)?;
        let candidate = match choose(&text, &known.all, &known.context) {
            Verdict::Convert(candidates) => {
                candidates.into_iter().next().ok_or(Refusal::NothingToFix)?
            }
            Verdict::Nothing => return Err(Refusal::NothingToFix),
            Verdict::Unsure(_) | Verdict::LooksRight(_) => {
                // Before the palette opens.
                drop(borrowed);
                let selection = Selection {
                    window: target,
                    text: text.clone(),
                };
                self.ask(text, Origin::Selection(selection));
                return Ok(());
            }
        };
        self.paste_over(borrowed, &backend, candidate.text, &target)?;
        if self.settings.get::<LayoutSettings>().switch_after {
            self.switch_to(&candidate.layout);
        }
        Ok(())
    }

    /// Pastes what the user chose over the selection, if that is still the same text. If not, it is
    /// copied instead.
    pub(super) fn replace(&self, selection: &Selection, fixed: FixedText) {
        let replaced = self.try_to_replace(selection, &fixed.text);
        let refusal = match replaced {
            Ok(()) => {
                if let Some(layout) = &fixed.layout {
                    self.switch_to(layout);
                }
                return;
            }
            Err(refusal) => refusal,
        };
        // What is on the clipboard would be lost by copying as well.
        if refusal == Refusal::NotWhole {
            self.notify.show(refusal.notice().unwrap_or_else(|| {
                Notice::new(Level::Warning, "Nothing was changed", refusal.reason())
            }));
            return;
        }
        if let Err(error) = self.copy(&Content::text(fixed.text)) {
            return self.notify.error("Nothing was copied", error);
        }
        // If the application copies after all, this is what has to come back.
        if let Some(late) = lock(&self.late).as_mut()
            && let Ok(now) = late.backend.current()
        {
            late.old = now;
        }
        let why = match refusal {
            Refusal::Failed(_) | Refusal::NoClipboard(_) | Refusal::KeysHeld => {
                format!("{} Select the text and paste.", refusal.reason())
            }
            _ => "The text is no longer selected. Select it and paste.".to_owned(),
        };
        (self.notify).show(Notice::new(Level::Warning, COPIED, why).with_tag(TAG));
    }

    fn try_to_replace(&self, selection: &Selection, fixed: &str) -> Result<(), Refusal> {
        let (_, target) = self.target()?;
        if target != selection.window {
            return Err(Refusal::Moved);
        }
        let backend = self.clipboard.backend();
        let backend = backend.map_err(|error| Refusal::NoClipboard(error.to_string()))?;
        let (borrowed, text) = self.copy_selection(&backend, &target)?;
        if text != selection.text {
            return Err(Refusal::NothingSelected);
        }
        self.paste_over(borrowed, &backend, fixed.to_owned(), &target)
    }

    /// The window that has the keyboard, once the user has let go of the shortcut and our own windows
    /// are gone, if texts may be fixed there.
    fn target(&self) -> Result<(FocusedWindow, Target), Refusal> {
        self.wait_for_others().map_err(Refusal::Failed)?;
        // The release of a shortcut is reported when its main key goes up.
        if !wait_for_modifiers(&self.input, LET_GO, BLIND_PAUSE) {
            return Err(Refusal::KeysHeld);
        }
        let window = self.input.focused_window().ok().flatten();
        let window = window.and_then(|window| Some((Target::of(&window)?, window)));
        let (target, window) = window.ok_or(Refusal::UnknownWindow)?;
        self.may_fix(&window)?;
        Ok((window, target))
    }

    /// Whether the settings let texts be fixed in this window.
    fn may_fix(&self, window: &FocusedWindow) -> Result<(), Refusal> {
        let settings: LayoutSettings = self.settings.get();
        if settings.skip_fullscreen && window.fullscreen == Some(true) {
            return Err(Refusal::FullScreen);
        }
        let ignored = self.settings.get::<ClipboardSettings>().ignored_apps;
        match is_left_alone(window, &settings.ignored_apps, &ignored) {
            true => Err(Refusal::LeftAlone),
            false => Ok(()),
        }
    }

    /// Whether keys can be pressed there: no modifier is held, and it has the keyboard.
    fn is_ready(&self, target: &Target) -> Result<(), Refusal> {
        if !wait_for_modifiers(&self.input, LET_GO, Duration::ZERO) {
            return Err(Refusal::KeysHeld);
        }
        match target.is_focused(&self.input) {
            true => Ok(()),
            false => Err(Refusal::Moved),
        }
    }

    /// Presses these keys, if the same window still has the keyboard and nothing is held that would make
    /// another shortcut of them. `just_before` can refuse as well.
    ///
    /// A macro may be typing, and then the keys have to wait until it is done. So all this is looked at
    /// where they are pressed, after the wait. Returns what `just_before` made, and how the pressing
    /// went: the application may have got the keys even if that failed.
    fn press_in<T: Send + 'static>(
        &self,
        target: &Target,
        keys: Shortcut,
        just_before: impl FnOnce() -> Result<T, Refusal> + Send + 'static,
    ) -> Result<(T, Result<(), Refusal>), Refusal> {
        let (input, target) = (self.input.clone(), target.clone());
        let pressed = self.input.simulate(move |simulator| {
            let holds = simulator.held_keys().iter().copied().collect::<Modifiers>();
            if holds != Modifiers::NONE || !wait_for_modifiers(&input, OURS_HELD, Duration::ZERO) {
                return Ok(Err(Refusal::KeysHeld));
            }
            if !target.is_focused(&input) {
                return Ok(Err(Refusal::Moved));
            }
            Ok(just_before().map(|made| {
                let pressed = simulator.shortcut(keys);
                (
                    made,
                    pressed.map_err(|error| Refusal::Failed(error.to_string())),
                )
            }))
        });
        pressed.map_err(|error| Refusal::Failed(error.to_string()))?
    }

    /// Lets the application copy what is selected. The clipboard is borrowed from then on.
    fn copy_selection<'a>(
        &'a self,
        backend: &'a Arc<dyn Backend>,
        target: &Target,
    ) -> Result<(Borrowed<'a>, String), Refusal> {
        let failed = |error: &dyn std::fmt::Display| Refusal::Failed(error.to_string());
        // The first keys of a run can take a moment.
        self.input
            .simulate(|input| input.prepare(copy_keys()))
            .map_err(|error| failed(&error))?;
        let engine = self.clipboard.engine().map_err(|error| failed(&error))?;
        // This can take a while, in which the user may copy something. That is then the old content.
        self.is_ready(target)?;
        let before = backend.changes();
        let old = backend.current().ok().filter(Current::is_whole);
        let old = old.ok_or(Refusal::NotWhole)?;

        let clipboard = backend.clone();
        let (unrecorded, pressed) = self.press_in(target, copy_keys(), move || {
            // Not `old` any more, and it must not be taken for the selection.
            if clipboard.changes() != before {
                return Err(Refusal::Copied);
            }
            Ok(engine.skip_next(UNRECORDED))
        })?;
        // From here on the application may copy at any time, however this ends.
        let until = Instant::now() + COPY_TIMEOUT;
        let mut refusal = pressed.err();
        while refusal.is_none() && backend.changes() == before {
            // Never the old content: that is not what is selected.
            if Instant::now() >= until {
                refusal = Some(Refusal::NothingSelected);
            }
            std::thread::sleep(LOOK);
        }
        if let Some(refusal) = refusal {
            *lock(&self.late) = Some(LateCopy {
                backend: backend.clone(),
                old,
                before,
                _unrecorded: unrecorded,
            });
            return Err(refusal);
        }
        let _unrecorded = unrecorded;
        let at = Instant::now();
        let mut borrowed = Borrowed {
            courier: self,
            backend: &**backend,
            old,
            holds: Holds::Copied(at, backend.changes()),
        };
        let copied = loop {
            std::thread::sleep(REST);
            let copied = backend.current();
            let changes = backend.changes();
            let is_same = matches!(borrowed.holds, Holds::Copied(_, last) if last == changes);
            borrowed.holds = Holds::Copied(at, changes);
            if is_same || Instant::now() >= until {
                break copied;
            }
        };
        let copied = copied.map_err(|error| failed(&error))?;
        if copied.sensitive {
            return Err(Refusal::LeftAlone);
        }
        let text = (copied.content.files().is_none())
            .then(|| copied.content.plain_text())
            .flatten()
            .filter(|text| !text.is_empty())
            .ok_or(Refusal::NothingSelected)?;
        // On Linux a line that is really selected is in the other clipboard as well.
        let is_selected = || matches!(backend.primary_text(), Ok(Some(other)) if other == text);
        if is_whole_line(&text) && !is_selected() {
            return Err(Refusal::WholeLine);
        }
        check_length(&text)?;
        Ok((borrowed, text))
    }

    /// Pastes this over the selection, waits until the application has read it, and brings the
    /// clipboard back.
    fn paste_over(
        &self,
        mut borrowed: Borrowed<'_>,
        backend: &Arc<dyn Backend>,
        text: String,
        target: &Target,
    ) -> Result<(), Refusal> {
        let before = backend.changes();
        let put = backend.set(&Content::text(text), true);
        let put = put.map_err(|error| Refusal::Failed(error.to_string()))?;
        borrowed.holds = Holds::Put(put);
        std::thread::sleep(MANAGER_PAUSE);
        self.is_ready(target)?;
        let clipboard = backend.clone();
        let keys = super::deliver::paste_keys(false);
        let (since, pressed) = self.press_in(target, keys, move || {
            // What was copied meanwhile would be pasted over the selection.
            match clipboard.changes() == before || clipboard.has(put) {
                true => Ok(Instant::now()),
                false => Err(Refusal::Copied),
            }
        })?;
        pressed?;
        if !backend.wait_until_read(since, PASTE_TIMEOUT) {
            return Err(Refusal::Failed("the app did not take the text".to_owned()));
        }
        std::thread::sleep(AFTER_PASTE);
        Ok(())
    }

    /// In a terminal the copy shortcut would stop the program. On Linux the selected text can be read
    /// without it, and the user pastes what they choose.
    fn fix_in_terminal(&self, backend: &dyn Backend, known: &Known) -> Result<(), Refusal> {
        if Platform::current() != Platform::Linux {
            return Err(Refusal::Terminal);
        }
        let text = backend.primary_text().map_err(|error| match error {
            ClipboardError::NotKept(Skipped::TooLarge) => Refusal::TooLong,
            ClipboardError::NotKept(_) => Refusal::LeftAlone,
            error => Refusal::NoClipboard(error.to_string()),
        })?;
        let text = text.filter(|text| !text.trim().is_empty());
        let text = text.ok_or(Refusal::NothingSelected)?;
        check_length(&text)?;
        if choose(&text, &known.all, &known.context) == Verdict::Nothing {
            return Err(Refusal::NothingToFix);
        }
        self.ask(text, Origin::Terminal);
        Ok(())
    }

    /// Lets the user choose in the palette.
    fn ask(&self, text: String, origin: Origin) {
        // Fails while quitting.
        let _ = (self.requests).send(Request::FixText(TextToFix { text, origin }));
    }
}

/// Waits until no modifier is held, which would make another shortcut of the ones that copy and paste.
/// False if that takes longer than `within`. Where the system does not tell, this waits for `blind`.
pub(super) fn wait_for_modifiers(input: &Input, within: Duration, blind: Duration) -> bool {
    let until = Instant::now() + within;
    loop {
        match input.held_modifiers() {
            Ok(Some(Modifiers::NONE)) => return true,
            Ok(Some(_)) if Instant::now() < until => std::thread::sleep(LOOK),
            Ok(Some(_)) => return false,
            told => {
                if let Err(error) = told {
                    log::debug!("the held modifiers are not known: {error}");
                }
                std::thread::sleep(blind);
                return true;
            }
        }
    }
}

fn check_length(text: &str) -> Result<(), Refusal> {
    match text.chars().nth(MAX_CHARS) {
        Some(_) => Err(Refusal::TooLong),
        None => Ok(()),
    }
}

/// Whether this is one line with its end, which many editors copy when nothing is selected.
fn is_whole_line(text: &str) -> bool {
    let line = text.strip_suffix('\n');
    let line = line.map(|line| line.strip_suffix('\r').unwrap_or(line));
    line.is_some_and(|line| !line.contains('\n'))
}

/// Whether the application of a window is on the list of those to leave alone, or on that of the
/// clipboard history.
pub(super) fn is_left_alone(window: &FocusedWindow, list: &[String], ignored: &[String]) -> bool {
    let names = names_of(window);
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    is_on(list, &names) || is_on(ignored, &names)
}

/// Everything that the application of a window is called.
fn names_of(window: &FocusedWindow) -> Vec<String> {
    let executable = window.executable.as_deref();
    let executable = executable.map(|path| path.to_string_lossy().into_owned());
    let names = [
        Some(window.app_id.clone()),
        window.process.clone(),
        executable,
    ];
    names.into_iter().flatten().collect()
}

/// What copies: Ctrl+C, on macOS Cmd+C.
fn copy_keys() -> Shortcut {
    let modifiers = match Platform::current() {
        Platform::MacOs => Modifiers::META,
        Platform::Linux | Platform::Windows => Modifiers::CTRL,
    };
    Shortcut::new(modifiers, Key::C)
}

#[cfg(test)]
mod tests;
