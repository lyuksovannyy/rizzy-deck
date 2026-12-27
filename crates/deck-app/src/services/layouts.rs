//! The keyboard layouts that are set up in the system: reading them, and switching.
//!
//! Every call that asks the system takes some milliseconds, and on macOS it waits for the main thread,
//! so none is for the main thread.

use super::state::lock;
use super::{Factory, Request, ServiceError};
use deck_core::command::{Command, CommandError, CommandRegistry};
use deck_core::flume::Sender;
use deck_input::InputError;
use deck_input::layouts::LayoutBackend;
use deck_layout::{Context, LayoutId};
use deck_palette::providers::layout::Layouts as Known;
use std::sync::{Arc, Mutex};

/// Opens the view of the palette that fixes a text which was typed in the wrong layout.
pub const FIX_TEXT: &str = "layout.fix_text";

/// The category of the commands.
const CATEGORY: &str = "Keyboard Layout";

/// Why the keyboard layouts cannot be read or switched. The text is for the user.
#[derive(Debug, thiserror::Error)]
pub enum LayoutsError {
    /// They are not part of this run, as in a test without back ends.
    #[error("reading the keyboard layouts is switched off")]
    Off,
    /// There is no back end for this system.
    #[error(transparent)]
    Service(#[from] ServiceError),
    /// The system refused.
    #[error(transparent)]
    Input(#[from] InputError),
    /// The user has removed the layout meanwhile.
    #[error("this layout is no longer set up")]
    Gone,
}

/// The layout was not switched.
#[derive(Debug)]
pub struct NotSwitched {
    /// What the active layout is called, if the system tells.
    pub active: Option<String>,
    /// Why.
    pub error: LayoutsError,
}

/// The keyboard layouts of the system. Clones share it.
#[derive(Clone, Default)]
pub struct Layouts {
    shared: Arc<Shared>,
}

#[derive(Default)]
struct Shared {
    open: Mutex<Option<Factory<Arc<dyn LayoutBackend>>>>,
    /// Opened with the first question.
    backend: Mutex<Option<Arc<dyn LayoutBackend>>>,
    /// The layout that a fix switched to last.
    last_target: Mutex<Option<LayoutId>>,
}

impl Layouts {
    /// Sets how the back end is opened. It is opened when somebody needs it.
    pub(super) fn set(&self, open: Factory<Arc<dyn LayoutBackend>>) {
        *lock(&self.shared.open) = Some(open);
    }

    /// The back end. One that did not open is tried again the next time.
    pub fn backend(&self) -> Result<Arc<dyn LayoutBackend>, LayoutsError> {
        let mut backend = lock(&self.shared.backend);
        if let Some(backend) = &*backend {
            return Ok(backend.clone());
        }
        let open = lock(&self.shared.open).clone().ok_or(LayoutsError::Off)?;
        let opened = open()?;
        log::info!("the keyboard layouts come from {}", opened.name());
        *backend = Some(opened.clone());
        Ok(opened)
    }

    /// The layouts as they are now, with what a choice between them depends on.
    pub fn read(&self) -> Result<Known, LayoutsError> {
        let backend = self.backend()?;
        let all = backend.list()?;
        // Without it a choice is still possible.
        let active = backend.active().unwrap_or_else(|error| {
            log::debug!("the active keyboard layout is not known: {error}");
            None
        });
        let active = active.and_then(|index| all.get(index));
        let context = Context {
            active: active.map(|layout| layout.id.clone()),
            last_target: lock(&self.shared.last_target).clone(),
            ..Context::default()
        };
        Ok(Known { all, context })
    }

    /// Switches to a layout, and returns when the system has confirmed it. Some desktops have a layout
    /// for each window, so call it while the window it is for has the keyboard.
    pub fn switch_to(&self, id: &LayoutId) -> Result<(), NotSwitched> {
        let nothing_known = |error| NotSwitched {
            active: None,
            error,
        };
        let backend = self.backend().map_err(nothing_known)?;
        let all = backend
            .list()
            .map_err(|error| nothing_known(error.into()))?;
        let switched = match all.iter().position(|layout| layout.id == *id) {
            Some(index) => backend.activate(index).map_err(LayoutsError::from),
            None => Err(LayoutsError::Gone),
        };
        switched.map_err(|error| {
            let active = backend.active().ok().flatten();
            NotSwitched {
                active: active.and_then(|index| Some(all.get(index)?.name.clone())),
                error,
            }
        })?;
        *lock(&self.shared.last_target) = Some(id.clone());
        Ok(())
    }

    /// The commands for the palette, shortcuts, macros and radial menus.
    pub(crate) fn register(&self, commands: &CommandRegistry, requests: Sender<Request>) {
        commands.register(
            Command::new(FIX_TEXT, "Fix Keyboard Layout of a Text\u{2026}")
                .with_category(CATEGORY)
                .with_icon("keyboard")
                .with_keywords([
                    "wrong layout",
                    "punto",
                    "caramba",
                    "xneur",
                    "unscramble",
                    "translit",
                    "ghbdtn",
                ]),
            Arc::new(move |_| {
                let sent = requests.send(Request::FixText(String::new()));
                sent.map_err(CommandError::failed)
            }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_input::layouts::FakeLayouts;
    use deck_layout::testing::{nl, ru, us};

    fn layouts() -> (Layouts, FakeLayouts) {
        let fake = FakeLayouts::new(vec![us(), ru()]);
        let layouts = Layouts::default();
        let opened = fake.clone();
        layouts.set(Arc::new(move || Ok(Arc::new(opened.clone()))));
        (layouts, fake)
    }

    #[test]
    fn they_are_read_anew_with_the_active_and_the_last_one() {
        let (layouts, fake) = layouts();
        let known = layouts.read().unwrap();
        assert_eq!(known.all.len(), 2);
        assert_eq!(known.context.active, Some(us().id));
        assert_eq!(known.context.last_target, None);
        layouts.switch_to(&ru().id).unwrap();
        assert_eq!(fake.switches(), [1]);
        let known = layouts.read().unwrap();
        assert_eq!(known.context.active, Some(ru().id));
        assert_eq!(known.context.last_target, Some(ru().id));
        fake.set_up(vec![nl()]);
        fake.hide_active(true);
        let known = layouts.read().unwrap();
        assert_eq!(known.all[0].id, nl().id);
        assert_eq!(known.context.active, None);
    }

    #[test]
    fn a_switch_that_fails_says_what_is_active() {
        let (layouts, fake) = layouts();
        fake.refuse_switch(true);
        let failed = layouts.switch_to(&ru().id).unwrap_err();
        assert_eq!(failed.active, Some(us().name));
        assert_eq!(layouts.read().unwrap().context.last_target, None);
        fake.refuse_switch(false);
        let failed = layouts.switch_to(&nl().id).unwrap_err();
        assert!(matches!(failed.error, LayoutsError::Gone));
        assert!(matches!(Layouts::default().read(), Err(LayoutsError::Off)));
    }

    #[test]
    fn a_back_end_that_did_not_open_is_tried_again() {
        let layouts = Layouts::default();
        let tries = Arc::new(Mutex::new(0));
        let count = tries.clone();
        layouts.set(Arc::new(move || {
            *lock(&count) += 1;
            match *lock(&count) {
                1 => Err(ServiceError::Off(super::super::ServiceId::Input)),
                _ => Ok(Arc::new(FakeLayouts::new(vec![us()]))),
            }
        }));
        assert!(layouts.read().is_err());
        assert!(layouts.read().is_ok() && layouts.read().is_ok());
        assert_eq!(*lock(&tries), 2);
    }
}
