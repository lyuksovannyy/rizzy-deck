//! What the palette's view and its search engine say to each other.

use deck_core::flume::{Receiver, Sender};
use deck_core::shortcut::Shortcut;
use gpui_kit::{AnyView, App, FocusHandle, Hsla, SharedString, Window};
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// The engine behind the palette.
///
/// Both methods run on the main thread and must return within a few milliseconds; slow work goes
/// to a thread that answers through [`Updates`].
pub trait PaletteModel: 'static {
    /// The rows for `query`, which is empty when the palette opens.
    ///
    /// Return what is known at once. If more is on its way, set [`Results::loading`] and send
    /// complete new results through `updates` as they come; each replaces everything shown, and the
    /// last one has `loading` off.
    ///
    /// This is called again without a change of the query after an action, to show its effect.
    fn search(&mut self, query: &str, updates: Updates, cx: &mut App) -> Results;

    /// Carries out an action of a row. `row` and `action` are the ids the model gave them.
    fn activate(&mut self, row: &str, action: &str, window: &mut Window, cx: &mut App) -> Outcome;

    /// The palette was closed: nobody waits for results any more.
    fn closed(&mut self, cx: &mut App) {
        let _ = cx;
    }
}

/// The way back for results that take a while. May be used from any thread.
#[derive(Clone)]
pub struct Updates {
    pub(super) search: u64,
    pub(super) current: Arc<AtomicU64>,
    pub(super) results: Sender<(u64, Results)>,
}

impl Updates {
    /// The way back to nobody but the receiver, for testing a model.
    pub fn channel() -> (Self, Receiver<(u64, Results)>) {
        let (results, receiver) = deck_core::flume::unbounded();
        let updates = Self {
            search: 0,
            current: Arc::default(),
            results,
        };
        (updates, receiver)
    }

    /// Replaces the results. Does nothing once the user has typed something else.
    pub fn send(&self, results: Results) {
        if self.is_wanted() {
            // Fails when the palette has been closed, which is as good as being ignored.
            let _ = self.results.send((self.search, results));
        }
    }

    /// Whether anybody still waits for this search. Long searches should check this and stop.
    pub fn is_wanted(&self) -> bool {
        self.current.load(Ordering::Relaxed) == self.search && !self.results.is_disconnected()
    }
}

/// What the palette shows for a query.
#[derive(Debug, Clone, Default)]
pub struct Results {
    /// The rows, in groups, best first.
    pub sections: Vec<Section>,
    /// Whether more is on its way.
    pub loading: bool,
    /// What to say if there are no rows. Without it, that nothing matches.
    pub nothing: Option<Nothing>,
}

/// What stands in the place of the rows if there are none.
#[derive(Debug, Clone)]
pub struct Nothing {
    /// An icon of [`crate::assets`], by its Lucide name.
    pub icon: SharedString,
    /// Why, in a few words.
    pub title: SharedString,
    /// A sentence about what to do.
    pub text: SharedString,
}

/// Rows under a common title.
#[derive(Debug, Clone, Default)]
pub struct Section {
    /// The title; none is drawn if this is empty.
    pub title: SharedString,
    /// The rows, best first.
    pub rows: Vec<Row>,
}

/// One result.
#[derive(Debug, Clone)]
pub struct Row {
    /// Identifies the row to the model and across updates, so it must not depend on the order.
    pub id: SharedString,
    /// The icon in front.
    pub icon: RowIcon,
    /// What it is.
    pub title: SharedString,
    /// The byte ranges of [`Self::title`] that match the query.
    pub matches: Vec<Range<usize>>,
    /// More about it, shown after the title.
    pub subtitle: SharedString,
    /// What stands at the right end.
    pub accessory: Accessory,
    /// What Tab puts into the field, if the row completes what was typed.
    pub completion: Option<SharedString>,
    /// What can be done with it. The first is what Enter does.
    pub actions: Vec<Action>,
    /// How it looks.
    pub kind: RowKind,
}

impl Row {
    /// A usual row with one action.
    pub fn new(
        id: impl Into<SharedString>,
        title: impl Into<SharedString>,
        primary: Action,
    ) -> Self {
        Self {
            id: id.into(),
            icon: RowIcon::Named("command".into()),
            title: title.into(),
            matches: Vec::new(),
            subtitle: SharedString::default(),
            accessory: Accessory::None,
            completion: None,
            actions: vec![primary],
            kind: RowKind::Item,
        }
    }
}

/// The icon of a [`Row`].
#[derive(Debug, Clone, PartialEq)]
pub enum RowIcon {
    /// An icon of [`crate::assets`], by its Lucide name.
    Named(SharedString),
    /// The same in a color that says something.
    Tinted(SharedString, Hsla),
    /// An image file, such as the icon of an application.
    File(Arc<Path>),
    /// An emoji, or another character or two.
    Emoji(SharedString),
}

/// How a [`Row`] looks.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum RowKind {
    /// Icon, title, subtitle.
    #[default]
    Item,
    /// The same with a second line.
    Detailed(
        /// The quiet text of that line.
        SharedString,
    ),
    /// A taller row with what was typed on the left and what it comes to on the right, in place of
    /// the title. The texts below say more about each side, such as "Kilometers".
    Calculation {
        /// What was typed.
        input: SharedString,
        /// What it is.
        input_label: SharedString,
        /// The result.
        output: SharedString,
        /// What that is.
        output_label: SharedString,
    },
}

/// What stands at the right end of a [`Row`].
#[derive(Debug, Clone, Default, PartialEq)]
pub enum Accessory {
    /// Nothing.
    #[default]
    None,
    /// A few words, such as the kind of the result or a value.
    Text(SharedString),
    /// The keys that do the same from anywhere.
    Shortcut(Shortcut),
}

/// Something to do with a [`Row`].
#[derive(Debug, Clone, PartialEq)]
pub struct Action {
    /// Identifies the action to the model, within its row.
    pub id: SharedString,
    /// What it does: "Open Setting".
    pub title: SharedString,
    /// Keys that carry it out directly while the row is selected. The first action has Enter.
    pub shortcut: Option<Shortcut>,
    /// Whether it cannot be undone.
    pub destructive: bool,
}

impl Action {
    /// An action without a shortcut.
    pub fn new(id: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            shortcut: None,
            destructive: false,
        }
    }

    /// Sets the shortcut, in the notation of [`crate::keys::parse`].
    pub fn with_shortcut(mut self, shortcut: &str) -> Self {
        self.shortcut = crate::keys::parse(shortcut);
        self
    }

    /// Marks it as one that cannot be undone.
    pub fn destructive(mut self) -> Self {
        self.destructive = true;
        self
    }
}

/// What happens to the palette after an action.
pub enum Outcome {
    /// It closes.
    Hide,
    /// It closes, and once its window is gone this happens. For everything that should find the
    /// desktop as it was before the palette opened, commands above all.
    HideThen(After),
    /// It stays, and searches again.
    Stay,
    /// It stays and says this at the bottom, such as "Copied".
    Done(SharedString),
    /// It stays and says what went wrong.
    Failed(SharedString),
    /// It shows another view, with a way back.
    Push(SubView),
    /// It stays with another search in the place of this one, and a way back.
    Search(Search),
    /// It stays and searches for something else, with the cursor at the end.
    SetQuery(SharedString),
    /// It stays until the work on another thread is done, and then does what that says. If it is
    /// closed meanwhile, the end of the work goes unnoticed.
    Later(Receiver<Finish>),
}

/// What happens after the palette has closed.
pub struct After {
    pub(crate) needs_focus: bool,
    run: Box<dyn FnOnce(&mut App)>,
}

impl After {
    /// Runs this on the main thread when the palette is gone.
    pub fn new(run: impl FnOnce(&mut App) + 'static) -> Self {
        Self {
            needs_focus: false,
            run: Box::new(run),
        }
    }

    /// Waits until another window has the keyboard as well, but not for long: what follows types
    /// into it.
    pub fn needs_focus(mut self, needs_focus: bool) -> Self {
        self.needs_focus = needs_focus;
        self
    }

    /// Does it now. The shell calls this; so may a test.
    pub fn run(self, cx: &mut App) {
        (self.run)(cx);
    }
}

/// What is left to do on the main thread after an [`Outcome::Later`].
pub type Finish = Box<dyn FnOnce(&mut Window, &mut App) -> Outcome + Send>;

/// Another search in the palette: a field, and rows with actions, over a model of its own.
///
/// Escape goes back to the usual search.
pub struct Search {
    /// Says what belongs in the field.
    pub placeholder: SharedString,
    /// What is in the field at first. One line.
    pub query: SharedString,
    /// Finds the rows. [`PaletteModel::closed`] is called when the user goes back.
    pub model: Box<dyn PaletteModel>,
}

/// A view inside the palette, below a header with its title and a way back.
///
/// Escape goes back unless the view handles it. The view scrolls on its own if it needs to.
pub struct SubView {
    /// Shown in the header.
    pub title: SharedString,
    /// The view.
    pub view: AnyView,
    /// What gets the keyboard. Without it the view cannot be used from the keyboard.
    pub focus: Option<FocusHandle>,
}
