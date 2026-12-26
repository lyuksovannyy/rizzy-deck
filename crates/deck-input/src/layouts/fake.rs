use super::{LayoutBackend, LayoutEvent, LayoutEvents};
use crate::error::{InputError, Result};
use deck_core::bus::Bus;
use deck_layout::Layout;
use parking_lot::Mutex;
use std::sync::Arc;

/// A [`LayoutBackend`] without a system, for tests. Clones share the layouts.
#[derive(Clone)]
pub struct FakeLayouts {
    state: Arc<Mutex<State>>,
    events: Bus<LayoutEvent>,
}

struct State {
    layouts: Vec<Layout>,
    active: usize,
    refuses_list: bool,
    refuses_switch: bool,
    hides_active: bool,
    switches: Vec<usize>,
}

impl FakeLayouts {
    /// These layouts; the first one is active. `deck_layout::testing` has some.
    pub fn new(layouts: Vec<Layout>) -> Self {
        Self {
            state: Arc::new(Mutex::new(State {
                layouts,
                active: 0,
                refuses_list: false,
                refuses_switch: false,
                hides_active: false,
                switches: Vec::new(),
            })),
            events: Bus::new(),
        }
    }

    /// The user switches by hand.
    pub fn select(&self, index: usize) {
        self.state.lock().active = index;
        self.events.publish(LayoutEvent::Active(index));
    }

    /// The user sets up other layouts. The first one is active.
    pub fn set_up(&self, layouts: Vec<Layout>) {
        let mut state = self.state.lock();
        state.layouts = layouts;
        state.active = 0;
        drop(state);
        self.events.publish(LayoutEvent::ListChanged);
    }

    /// Whether [`LayoutBackend::list`] fails.
    pub fn refuse_list(&self, refuses: bool) {
        self.state.lock().refuses_list = refuses;
    }

    /// Whether [`LayoutBackend::activate`] fails, as on GNOME.
    pub fn refuse_switch(&self, refuses: bool) {
        self.state.lock().refuses_switch = refuses;
    }

    /// Whether [`LayoutBackend::active`] does not know.
    pub fn hide_active(&self, hides: bool) {
        self.state.lock().hides_active = hides;
    }

    /// What [`LayoutBackend::activate`] switched to, in order.
    pub fn switches(&self) -> Vec<usize> {
        self.state.lock().switches.clone()
    }
}

impl LayoutBackend for FakeLayouts {
    fn name(&self) -> &'static str {
        "fake"
    }

    fn list(&self) -> Result<Vec<Layout>> {
        let state = self.state.lock();
        if state.refuses_list {
            return Err(InputError::service("fake layouts", "asked not to list"));
        }
        Ok(state.layouts.clone())
    }

    fn active(&self) -> Result<Option<usize>> {
        let state = self.state.lock();
        Ok((!state.hides_active).then_some(state.active))
    }

    fn activate(&self, index: usize) -> Result<()> {
        let mut state = self.state.lock();
        if state.refuses_switch {
            return Err(InputError::service("fake layouts", "asked not to switch"));
        }
        if index >= state.layouts.len() {
            return Err(InputError::service("fake layouts", "no such layout"));
        }
        state.switches.push(index);
        let changed = std::mem::replace(&mut state.active, index) != index;
        drop(state);
        if changed {
            self.events.publish(LayoutEvent::Active(index));
        }
        Ok(())
    }

    fn watch(&self) -> Result<LayoutEvents> {
        Ok(LayoutEvents::new(self.events.subscribe(), || {}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_layout::testing::{ru, us};

    #[test]
    fn switching_is_reported() {
        let layouts = FakeLayouts::new(vec![us(), ru()]);
        let events = layouts.watch().unwrap();
        assert_eq!(layouts.active().unwrap(), Some(0));
        layouts.activate(1).unwrap();
        layouts.activate(1).unwrap();
        layouts.select(0);
        layouts.set_up(vec![us()]);
        let seen: Vec<_> = events.receiver().try_iter().collect();
        let (active, list) = (LayoutEvent::Active, LayoutEvent::ListChanged);
        assert_eq!(seen, [active(1), active(0), list]);
        assert_eq!(layouts.switches(), [1, 1]);
        assert!(layouts.activate(1).is_err(), "it is gone");
    }

    #[test]
    fn a_refused_switch_changes_nothing() {
        let layouts = FakeLayouts::new(vec![us(), ru()]);
        layouts.refuse_switch(true);
        assert!(layouts.activate(1).is_err());
        assert_eq!(layouts.active().unwrap(), Some(0));
        assert!(layouts.switches().is_empty());
        layouts.hide_active(true);
        layouts.refuse_list(true);
        assert_eq!(layouts.active().unwrap(), None);
        assert!(layouts.list().is_err());
    }
}
