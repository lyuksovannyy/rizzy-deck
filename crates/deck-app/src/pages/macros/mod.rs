//! The macros page: a list of macros and the editor of the selected one.
//!
//! Every change is saved as it is made, by [`store::Writer`], and the service gives the shortcut to
//! the system anew after each. What the list shows is the page's own copy, so that nothing waits
//! for the disk.

mod apps;
mod edit;
mod editor;
mod form;
mod history;
mod list_field;
mod look;
mod picker;
mod record;
mod store;

pub use editor::MacroEditor;
pub use form::ActionForm;
pub use list_field::ListField;
pub use record::RecordPanel;

use super::Page;
use crate::bridge;
use crate::mod_key;
use crate::services::{ServiceError, ServiceId, Services};
use crate::shell::page_width;
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{EmptyState, Keycaps, PageScaffold, ROW_INSET, icon};
use deck_macros::{
    ActiveMacro, AppFilter, ImportReport, Macro, MacroEvent, MacroId, Phase, TriggerMode, pushie,
};
use editor::{DragLabel, EditorEvent};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use look::Words as _;
use std::path::PathBuf;
use std::time::Duration;
use store::{MacroOrder, Writer, Written};

/// The width of the page, in design pixels, below which the list and the editor take turns.
const SINGLE_BELOW: f32 = 640.0;
const LIST_WIDTH: f32 = 272.0;
const ROW: f32 = 56.0;
/// How long a deleted macro can be brought back.
const UNDO_DELETE: Duration = Duration::from_secs(10);

actions!(
    macros,
    [
        /// Makes a new macro.
        New,
        /// Puts the cursor in the search field.
        Search,
        /// Takes the last change of the macro back.
        Undo,
        /// Makes the change again that was taken back.
        Redo,
        /// Starts or stops a test run of the macro.
        TestRun,
    ]
);

/// A macro on its way to another place in the list.
struct Dragged(MacroId);

/// What the import from pushie brought.
enum Import {
    Running,
    Done {
        text: SharedString,
        details: Vec<SharedString>,
        failed: bool,
    },
}

/// A macro that was just deleted, and its place.
struct Deleted {
    makro: Macro,
    index: usize,
    _forget: Task<()>,
}

/// The page's view.
pub struct MacrosPage {
    /// Every macro in the order of the list, with the changes that are not saved yet.
    macros: Vec<Macro>,
    editor: Option<Entity<MacroEditor>>,
    /// Whether the editor is shown where there is only room for one of the two.
    in_editor: bool,
    search: Entity<InputState>,
    active: Vec<ActiveMacro>,
    import: Option<Import>,
    deleted: Option<Deleted>,
    /// Why the last change is not on the disk.
    unsaved: Option<SharedString>,
    focus: FocusHandle,
    list_focus: FocusHandle,
    scroll: ScrollHandle,
    /// Follows what runs, once the service does.
    events: Option<Task<()>>,
}

impl Page for MacrosPage {
    const ID: &'static str = "macros";
    const TITLE: &'static str = "Macros";
    const ICON: &'static str = "workflow";

    fn install(cx: &mut App) {
        Services::global(cx).register_section::<MacroOrder>();
        Writer::install(cx);
        picker::bind_keys(cx);
        // The second context beats what a text field does with the keys.
        for context in ["Macros", "Macros > Input"] {
            let context = Some(context);
            cx.bind_keys([
                KeyBinding::new(mod_key!("n"), New, context),
                KeyBinding::new(mod_key!("f"), Search, context),
                KeyBinding::new(mod_key!("z"), Undo, context),
                KeyBinding::new(mod_key!("shift-z"), Redo, context),
                KeyBinding::new(mod_key!("y"), Redo, context),
                KeyBinding::new(mod_key!("enter"), TestRun, context),
            ]);
        }
    }

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let services = Services::global(cx).clone();
        let writer = cx.global::<Writer>().clone();
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search macros\u{2026}"));
        cx.subscribe_in(&search, window, |this, _, event, window, cx| match event {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter { .. } => {
                if let Some(first) = this.found(cx).first().map(|makro| makro.id.clone()) {
                    this.open(&first, window, cx);
                    this.list_focus.focus(window, cx);
                }
            }
            InputEvent::Focus | InputEvent::Blur => {}
        })
        .detach();
        follow(
            services.macros.subscribe(),
            window,
            cx,
            |this, _, window, cx| {
                this.reload(window, cx);
            },
        );
        follow(
            services.changes(),
            window,
            cx,
            |this, changed, window, cx| {
                if changed.contains(&ServiceId::Macros) {
                    this.reload(window, cx);
                }
                this.follow_health(cx);
                cx.notify();
            },
        );
        follow(
            services.shortcuts.subscribe(),
            window,
            cx,
            |this, _, _, cx| {
                this.follow_health(cx);
            },
        );
        follow(
            services.diagnostics.subscribe(),
            window,
            cx,
            |_, _, _, cx| {
                cx.notify();
            },
        );
        follow(writer.subscribe(), window, cx, |this, written, _, cx| {
            for Written { error, .. } in written {
                this.unsaved = error.map(Into::into);
            }
            cx.notify();
        });

        let mut this = Self {
            macros: Vec::new(),
            editor: None,
            in_editor: false,
            search,
            active: Vec::new(),
            import: None,
            deleted: None,
            unsaved: None,
            focus: cx.focus_handle(),
            list_focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            events: None,
        };
        this.reload(window, cx);
        this
    }

    fn initial_focus(&self) -> Option<FocusHandle> {
        Some(self.list_focus.clone())
    }
}

/// Calls the handler for what a service reports, for as long as the page lives.
fn follow<M: 'static>(
    receiver: deck_core::flume::Receiver<M>,
    window: &Window,
    cx: &Context<MacrosPage>,
    handler: impl Fn(&mut MacrosPage, Vec<M>, &mut Window, &mut Context<MacrosPage>) + 'static,
) {
    cx.spawn_in(window, async move |page, cx| {
        while let Ok(first) = receiver.recv_async().await {
            let mut batch = vec![first];
            batch.extend(receiver.try_iter());
            let update = page.update_in(cx, |page, window, cx| handler(page, batch, window, cx));
            if update.is_err() {
                break;
            }
        }
    })
    .detach();
}

impl MacrosPage {
    /// The macros in the order of the list.
    pub fn macros(&self) -> &[Macro] {
        &self.macros
    }

    /// The editor of the selected macro.
    pub fn editor(&self) -> Option<&Entity<MacroEditor>> {
        self.editor.as_ref()
    }

    /// The macro that the editor shows.
    fn current(&self, cx: &App) -> Option<MacroId> {
        let editor = self.editor.as_ref()?;
        Some(editor.read(cx).draft().id.clone())
    }

    fn place(&self, id: &MacroId) -> Option<usize> {
        self.macros.iter().position(|makro| makro.id == *id)
    }

    /// Reads the macros again, such as after an import.
    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let services = Services::global(cx).clone();
        let list = services.macros.list();
        self.macros = list.iter().map(|makro| makro.as_ref().clone()).collect();
        cx.global::<Writer>().overlay(&mut self.macros);
        services.settings.get::<MacroOrder>().sort(&mut self.macros);
        if self.events.is_none()
            && let Ok(engine) = services.macros.engine()
        {
            self.active = engine.active();
            let events = engine.subscribe();
            self.events = Some(bridge::deliver(events, cx, Self::on_engine_events));
        }
        let current = self.current(cx);
        match current.filter(|id| self.place(id).is_some()) {
            // The editor has the newest version of its macro, which is saved from there. Only what
            // it runs or refers to may have changed.
            Some(_) => {
                if let Some(editor) = &self.editor {
                    editor.update(cx, |editor, cx| editor.check(cx));
                }
            }
            None => {
                self.editor = None;
                if let Some(first) = self.macros.first().map(|makro| makro.id.clone()) {
                    self.show(&first, window, cx);
                } else {
                    self.in_editor = false;
                }
            }
        }
        self.follow_health(cx);
        cx.notify();
    }

    fn follow_health(&self, cx: &mut Context<Self>) {
        if let Some(editor) = &self.editor {
            editor.update(cx, |editor, cx| editor.follow_health(cx));
        }
    }

    fn on_engine_events(&mut self, events: Vec<MacroEvent>, cx: &mut Context<Self>) {
        // A macro that loops makes a thousand steps a second, which change nothing here.
        let matters = events.iter().any(|event| match event {
            MacroEvent::Started { .. } | MacroEvent::Finished { .. } => true,
            MacroEvent::Step { path, .. } => path.phase == Phase::Release,
            MacroEvent::Skipped { .. } | MacroEvent::Error { .. } => false,
        });
        if matters {
            let engine = Services::global(cx).macros.engine();
            let active = engine.map(|engine| engine.active()).unwrap_or_default();
            if self.active != active {
                self.active = active;
                cx.notify();
            }
        }
        if let Some(editor) = &self.editor {
            editor.update(cx, |editor, cx| {
                for event in &events {
                    editor.on_engine_event(event, cx);
                }
            });
        }
    }

    // The list.

    /// The macros that match the search.
    fn found(&self, cx: &App) -> Vec<&Macro> {
        let query = self.search.read(cx).value().to_lowercase();
        let words: Vec<&str> = query.split_whitespace().collect();
        let matches = |makro: &&Macro| {
            let shortcut = makro.trigger.shortcut.map(|shortcut| shortcut.to_string());
            let apps = &makro.target_apps;
            let text = format!(
                "{} {} {} {} {}",
                makro.name,
                makro.description,
                shortcut.unwrap_or_default(),
                apps.allow.join(" "),
                apps.deny.join(" ")
            )
            .to_lowercase();
            words.iter().all(|word| text.contains(word))
        };
        self.macros.iter().filter(matches).collect()
    }

    /// Shows a macro in the editor.
    fn show(&mut self, id: &MacroId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.place(id) else {
            return;
        };
        self.scroll.scroll_to_item(index);
        if self.current(cx).as_ref() == Some(id) {
            return;
        }
        let makro = self.macros[index].clone();
        let editor = cx.new(|cx| MacroEditor::new(makro, window, cx));
        cx.subscribe_in(&editor, window, |this, editor, event, window, cx| {
            let id = editor.read(cx).draft().id.clone();
            match event {
                EditorEvent::Changed { makro, typing } => {
                    this.store(makro.as_ref().clone(), *typing, cx);
                }
                EditorEvent::Duplicate => this.duplicate(&id, window, cx),
                EditorEvent::Delete => this.delete(&id, window, cx),
            }
        })
        .detach();
        self.editor = Some(editor);
        cx.notify();
    }

    /// Shows a macro in the editor, and the editor where there is only room for one thing.
    pub fn open(&mut self, id: &MacroId, window: &mut Window, cx: &mut Context<Self>) {
        self.show(id, window, cx);
        self.in_editor = true;
        cx.notify();
    }

    /// Takes a change into the list and saves it.
    fn store(&mut self, makro: Macro, typing: bool, cx: &mut Context<Self>) {
        if let Some(place) = self.place(&makro.id) {
            self.macros[place] = makro.clone();
        }
        cx.global::<Writer>().save(makro, typing);
        cx.notify();
    }

    fn store_order(&self, cx: &App) {
        MacroOrder::store(&self.macros, &Services::global(cx).settings);
    }

    fn add(&mut self, makro: Macro, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let id = makro.id.clone();
        self.macros
            .insert(index.min(self.macros.len()), makro.clone());
        self.store_order(cx);
        self.store(makro, false, cx);
        self.search
            .update(cx, |search, cx| search.set_value("", window, cx));
        self.open(&id, window, cx);
    }

    /// Makes a macro and lets the user name it.
    pub fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if Services::global(cx).macros.engine().is_err() {
            return;
        }
        self.add(Macro::new("New macro"), self.macros.len(), window, cx);
        if let Some(editor) = &self.editor {
            let editor = editor.clone();
            // The field is drawn first.
            window.defer(cx, move |window, cx| {
                editor.update(cx, |editor, cx| editor.focus_name(window, cx));
            });
        }
    }

    fn duplicate(&mut self, id: &MacroId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.place(id) else {
            return;
        };
        let mut copy = self.macros[index].clone();
        copy.id = MacroId::random();
        copy.name = format!("{} copy", name_of(&copy));
        // Two macros cannot have the same keys.
        copy.trigger.shortcut = None;
        self.add(copy, index + 1, window, cx);
    }

    fn delete(&mut self, id: &MacroId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.place(id) else {
            return;
        };
        let makro = self.macros.remove(index);
        cx.global::<Writer>().delete(id.clone());
        self.store_order(cx);
        if self.current(cx).as_ref() == Some(id) {
            self.editor = None;
            self.in_editor = false;
            let next = self.macros.get(index).or(self.macros.last());
            if let Some(next) = next.map(|makro| makro.id.clone()) {
                self.show(&next, window, cx);
            }
        }
        self.list_focus.focus(window, cx);
        let forget = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(UNDO_DELETE).await;
            // Fails when the page is gone.
            let _ = this.update(cx, |this, cx| {
                this.deleted = None;
                cx.notify();
            });
        });
        self.deleted = Some(Deleted {
            makro,
            index,
            _forget: forget,
        });
        cx.notify();
    }

    /// Brings back the macro that was deleted last.
    fn restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Deleted { makro, index, .. }) = self.deleted.take() {
            self.add(makro, index, window, cx);
        }
    }

    fn set_enabled(&mut self, id: &MacroId, enabled: bool, cx: &mut Context<Self>) {
        if self.current(cx).as_ref() == Some(id) {
            // It goes into the history there.
            if let Some(editor) = &self.editor {
                editor.update(cx, |editor, cx| editor.set_enabled(enabled, cx));
            }
        } else if let Some(place) = self.place(id) {
            let mut makro = self.macros[place].clone();
            makro.enabled = enabled;
            self.store(makro, false, cx);
        }
    }

    /// Moves a macro to where another one is.
    fn move_to(&mut self, id: &MacroId, to: usize, cx: &mut Context<Self>) {
        if let Some(from) = self.place(id)
            && to < self.macros.len()
        {
            let makro = self.macros.remove(from);
            self.macros.insert(to, makro);
            self.scroll.scroll_to_item(to);
            self.store_order(cx);
            cx.notify();
        }
    }

    /// Carries out a key press in the list. False if it means nothing there.
    fn press(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (key, held) = (keystroke.key.as_str(), &keystroke.modifiers);
        let ids: Vec<MacroId> = self.found(cx).iter().map(|m| m.id.clone()).collect();
        let current = self.current(cx);
        let place = current
            .as_ref()
            .and_then(|current| ids.iter().position(|id| id == current));
        let is_plain = !held.modified();
        let to = match (key, place) {
            ("up", Some(place)) if is_plain => Some(place.saturating_sub(1)),
            ("down", Some(place)) if is_plain => Some((place + 1).min(ids.len() - 1)),
            ("up" | "down", None) | ("home", _) if is_plain => Some(0),
            ("end", _) if is_plain => Some(ids.len().saturating_sub(1)),
            _ => None,
        };
        if let Some(to) = to {
            if let Some(id) = ids.get(to) {
                self.show(id, window, cx);
            }
            return true;
        }
        let (Some(id), Some(_)) = (current, place) else {
            return false;
        };
        let Some(index) = self.place(&id) else {
            return false;
        };
        match key {
            "enter" if is_plain => {
                self.open(&id, window, cx);
                if let Some(editor) = &self.editor {
                    editor.update(cx, |editor, cx| editor.focus_actions(window, cx));
                }
            }
            "space" if is_plain => {
                let enabled = self.macros[index].enabled;
                self.set_enabled(&id, !enabled, cx);
            }
            "delete" | "backspace" if is_plain => self.delete(&id, window, cx),
            "d" if held.secondary(cx) => self.duplicate(&id, window, cx),
            // Only the whole list has an order.
            "up" if held.alt && ids.len() == self.macros.len() && index > 0 => {
                self.move_to(&id, index - 1, cx);
            }
            "down" if held.alt && ids.len() == self.macros.len() => {
                self.move_to(&id, index + 1, cx);
            }
            _ => return false,
        }
        true
    }

    // The import.

    /// Imports the macros of pushie, if it is or was here.
    fn import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match pushie::default_dir() {
            Some(folder) => self.import_from(folder, window, cx),
            None => {
                self.import = Some(Import::Done {
                    text: "There are no macros of pushie in ~/.config/pushie.".into(),
                    details: Vec::new(),
                    failed: true,
                });
                cx.notify();
            }
        }
    }

    /// Imports the macros of pushie from a folder.
    pub fn import_from(&mut self, folder: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.import = Some(Import::Running);
        cx.notify();
        let macros = Services::global(cx).macros.clone();
        let work = cx.background_spawn(async move { macros.import_pushie(&folder) });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            // Fails when the window was closed meanwhile.
            let _ = this.update_in(cx, |this, window, cx| {
                let first = result.as_ref().ok().and_then(|report| {
                    let (first, _) = report.imported.first()?;
                    Some(first.id.clone())
                });
                this.import = Some(match result {
                    Ok(report) => summary_of(&report),
                    Err(error) => Import::Done {
                        text: editor::sentence(&error.to_string()).into(),
                        details: Vec::new(),
                        failed: true,
                    },
                });
                this.reload(window, cx);
                this.store_order(cx);
                if let Some(first) = first {
                    this.show(&first, window, cx);
                }
            });
        })
        .detach();
    }

    // Drawing.

    /// What the macro does right now, or how it is started and where.
    fn state_of(&self, makro: &Macro) -> (SharedString, bool) {
        let active = self.active.iter().find(|active| active.id == makro.id);
        if let Some(active) = active {
            let holds = matches!(makro.trigger.mode, TriggerMode::Hold { .. });
            let held = holds && active.phase == Phase::Press;
            return (if held { "Held" } else { "Running" }.into(), true);
        }
        let mode = match makro.trigger.mode {
            TriggerMode::Once { .. } => "Once",
            TriggerMode::Hold { .. } => "While held",
            TriggerMode::Toggle => "Toggle",
        };
        match apps_text(&makro.target_apps) {
            Some(apps) => (format!("{mode} \u{b7} {apps}").into(), false),
            None => (mode.into(), false),
        }
    }

    fn render_row(
        &self,
        makro: &Macro,
        position: (usize, usize),
        focused: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = cx.tokens().clone();
        let id = makro.id.clone();
        let name = name_of(makro);
        let is_current = self.current(cx).as_ref() == Some(&id);
        let (state, is_active) = self.state_of(makro);
        let (rest, hovered, pressed) = if is_current && focused {
            (
                tokens.selected,
                tokens.selected_hover,
                tokens.selected_pressed,
            )
        } else if is_current {
            (tokens.hovered, tokens.hovered, tokens.pressed)
        } else {
            (tokens.hovered.opacity(0.0), tokens.hovered, tokens.pressed)
        };
        let (click, switch, drop) = (id.clone(), id.clone(), id.clone());
        let label = name.clone();
        let accent = tokens.accent;
        let can_move = position.1 == self.macros.len();
        div()
            .flex_none()
            .border_t_2()
            .border_color(accent.opacity(0.0))
            .drag_over::<Dragged>(move |style, _, _, _| style.border_color(accent))
            .on_drop(cx.listener(move |this, Dragged(from), _, cx| {
                if let Some(to) = this.place(&drop) {
                    this.move_to(from, to, cx);
                }
            }))
            .child(
                div()
                    .id(SharedString::from(format!("macro-{id}")))
                    .role(Role::ListBoxOption)
                    .aria_label(format!("{name}, {state}"))
                    .aria_selected(is_current)
                    .aria_position_in_set(position.0 + 1)
                    .aria_size_of_set(position.1)
                    .test_support()
                    .h(u(ROW))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap(u(4.0))
                    .px(u(ROW_INSET))
                    .rounded(px(radius::CONTROL))
                    .bg(rest)
                    .hover(|style| style.bg(hovered))
                    .active(|style| style.bg(pressed))
                    .line_height(u(20.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(u(8.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .when(!makro.enabled, |this| {
                                        this.text_color(tokens.text_tertiary)
                                    })
                                    .child(name),
                            )
                            .child(
                                // A click on it is not one on the row.
                                div()
                                    .id("switch")
                                    .flex_none()
                                    .on_click(|_, _, cx| cx.stop_propagation())
                                    .child(
                                        Switch::new(SharedString::from(format!("enable-{id}")))
                                            .small()
                                            .tab_stop(false)
                                            .checked(makro.enabled)
                                            .accessibility_label(format!("Enable {label}"))
                                            .on_click(cx.listener(
                                                move |this, on: &bool, _, cx| {
                                                    this.set_enabled(&switch, *on, cx);
                                                },
                                            )),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .h(u(20.0))
                            .flex()
                            .items_center()
                            .gap(u(8.0))
                            .text_size(u(text::SMALL))
                            .text_color(if is_active {
                                tokens.accent_text
                            } else {
                                tokens.text_tertiary
                            })
                            .when(is_active, |this| {
                                this.child(
                                    div()
                                        .size(u(6.0))
                                        .flex_none()
                                        .rounded_full()
                                        .bg(tokens.accent),
                                )
                            })
                            .child(div().flex_1().min_w_0().truncate().child(state))
                            .children(makro.trigger.shortcut.map(Keycaps::new)),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.list_focus.focus(window, cx);
                        this.open(&click, window, cx);
                    }))
                    .when(can_move, |this| {
                        this.on_drag(Dragged(id), move |_, _, _, cx| {
                            cx.stop_propagation();
                            cx.new(|_| DragLabel(label.clone().into()))
                        })
                    }),
            )
            .into_any_element()
    }

    fn render_list(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tokens = cx.tokens().clone();
        let focused = self.list_focus.contains_focused(window, cx);
        let found = self.found(cx);
        let count = found.len();
        let rows: Vec<AnyElement> = found
            .into_iter()
            .enumerate()
            .map(|(index, makro)| self.render_row(makro, (index, count), focused, cx))
            .collect();
        let query = self.search.read(cx).value();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div().flex_none().p(u(8.0)).child(
                    Input::new(&self.search)
                        .id("macros-search")
                        .aria_label("Search macros")
                        .small()
                        .cleanable(true)
                        .text_size(u(text::BODY))
                        .prefix(icon("search", 14.0, tokens.text_tertiary)),
                ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(
                        div()
                            .id("macros-list")
                            .role(Role::ListBox)
                            .aria_label("Macros")
                            .test_support()
                            .track_focus(&self.list_focus)
                            .tab_index(0)
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .px(u(8.0))
                            .pb(u(8.0))
                            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                                if this.list_focus.is_focused(window)
                                    && this.press(&event.keystroke, window, cx)
                                {
                                    cx.stop_propagation();
                                }
                            }))
                            .when(rows.is_empty(), |this| {
                                this.child(
                                    div()
                                        .px(u(ROW_INSET))
                                        .py(u(8.0))
                                        .text_color(tokens.text_secondary)
                                        .child(format!(
                                            "Nothing matches \u{201c}{}\u{201d}.",
                                            query.trim()
                                        )),
                                )
                            })
                            .children(rows),
                    )
                    .vertical_scrollbar(&self.scroll),
            )
            .children(self.deleted.as_ref().map(|deleted| {
                div()
                    .id("deleted")
                    .role(Role::Status)
                    .aria_label(format!("Deleted {}", name_of(&deleted.makro)))
                    .test_support()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .pl(u(8.0 + ROW_INSET))
                    .pr(u(8.0))
                    .py(u(8.0))
                    .border_t_1()
                    .border_color(tokens.separator)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(tokens.text_secondary)
                            .child(format!("Deleted {}", name_of(&deleted.makro))),
                    )
                    .child(
                        Button::new("restore")
                            .outline()
                            .small()
                            .words("Undo")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.restore(window, cx);
                            })),
                    )
            }))
    }

    /// Lines above everything about what does not work or has just happened.
    fn render_notices(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let services = Services::global(cx).clone();
        let mut notices = Vec::new();
        if let Some(problem) = &self.unsaved {
            let retry = Button::new("save-again")
                .outline()
                .small()
                .words("Save again")
                .on_click(cx.listener(|_, _, _, cx| cx.global::<Writer>().retry()));
            let title = "The last change is not saved.";
            let details = vec![editor::sentence(problem).into()];
            notices.push(notice(
                "unsaved",
                title.into(),
                details,
                true,
                Some(retry),
                cx,
            ));
        }
        if let Err(ServiceError::Unavailable { problem, fix, .. }) = services.input.status() {
            let title = "Macros cannot press keys or move the mouse.";
            let details = std::iter::once(problem).chain(fix).map(Into::into);
            notices.push(notice(
                "input",
                title.into(),
                details.collect(),
                true,
                None,
                cx,
            ));
        }
        let files = services.diagnostics.of(ServiceId::Macros);
        let files = files
            .into_iter()
            .filter(|found| found.key.starts_with("file:"));
        let files: Vec<SharedString> = files.map(|found| found.problem.into()).collect();
        if !files.is_empty() {
            let title = match files.len() {
                1 => "A macro could not be read and is not in the list.".to_owned(),
                count => format!("{count} macros could not be read and are not in the list."),
            };
            notices.push(notice("files", title.into(), files, true, None, cx));
        }
        match &self.import {
            None => {}
            Some(Import::Running) => {
                notices.push(notice(
                    "import",
                    "Importing from pushie\u{2026}".into(),
                    Vec::new(),
                    false,
                    None,
                    cx,
                ));
            }
            Some(Import::Done {
                text,
                details,
                failed,
            }) => {
                let dismiss = Button::new("dismiss-import")
                    .ghost()
                    .small()
                    .icon(icon("x", 14.0, cx.tokens().text_secondary))
                    .accessibility_label("Close")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.import = None;
                        cx.notify();
                    }));
                let (text, details) = (text.clone(), details.clone());
                notices.push(notice("import", text, details, *failed, Some(dismiss), cx));
            }
        }
        notices
    }
}

/// A line about something, with details below and something to do about it.
fn notice(
    id: &'static str,
    title: SharedString,
    details: Vec<SharedString>,
    is_problem: bool,
    action: Option<Button>,
    cx: &App,
) -> AnyElement {
    let tokens = cx.tokens();
    let (name, color) = if is_problem {
        ("triangle-alert", tokens.danger)
    } else {
        ("info", tokens.text_secondary)
    };
    div()
        .id(SharedString::from(format!("notice-{id}")))
        .role(if is_problem {
            Role::Alert
        } else {
            Role::Status
        })
        .aria_label(title.clone())
        .test_support()
        .flex_none()
        .flex()
        .items_start()
        .gap(u(12.0))
        .px(u(20.0))
        .py(u(8.0))
        .border_b_1()
        .border_color(tokens.separator)
        .line_height(u(20.0))
        .child(icon(name, 16.0, color).flex_none().mt(u(2.0)))
        .child(
            div()
                .id("notice-text")
                .flex_1()
                .min_w_0()
                .max_h(u(140.0))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .child(title)
                .children(
                    details
                        .into_iter()
                        .map(|text| div().text_color(tokens.text_secondary).child(text)),
                ),
        )
        .children(action)
        .into_any_element()
}

/// What an import did, in words.
fn summary_of(report: &ImportReport) -> Import {
    let (imported, existing) = (report.imported.len(), report.existing.len());
    let plural = |count: usize| if count == 1 { "macro" } else { "macros" };
    let mut text = match (imported, existing) {
        (0, 0) => "There was no macro to import.".to_owned(),
        (0, _) => "Every macro of pushie is here already.".to_owned(),
        (_, 0) => format!("Imported {imported} {} from pushie.", plural(imported)),
        _ => format!(
            "Imported {imported} {} from pushie. {existing} {} here already.",
            plural(imported),
            if existing == 1 { "was" } else { "were" }
        ),
    };
    if !report.failed.is_empty() {
        let count = report.failed.len();
        text = format!("{text} {count} could not be read.");
    }
    let mut details: Vec<SharedString> = Vec::new();
    for (path, error) in &report.failed {
        let file = path.file_name().unwrap_or(path.as_os_str());
        let file = file.to_string_lossy();
        details.push(format!("{file}: {}", editor::sentence(&error.to_string())).into());
    }
    for (makro, notes) in &report.imported {
        for note in notes {
            let note = editor::sentence(note);
            details.push(format!("{}: {note}", name_of(makro)).into());
        }
    }
    if imported > 0 {
        let hint = "If pushie still runs, quit it. Both would react to the same keys.";
        details.push(hint.into());
    }
    Import::Done {
        text: text.into(),
        details,
        failed: !report.failed.is_empty(),
    }
}

fn name_of(makro: &Macro) -> String {
    match makro.name.trim() {
        "" => "Untitled macro".to_owned(),
        name => name.to_owned(),
    }
}

/// Where a macro works, if not everywhere.
fn apps_text(apps: &AppFilter) -> Option<String> {
    match (apps.allow.is_empty(), apps.deny.is_empty()) {
        (true, true) => None,
        (false, _) => Some(apps.allow.join(", ")),
        (true, false) => Some(format!("not in {}", apps.deny.join(", "))),
    }
}

impl Render for MacrosPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens().clone();
        let services = Services::global(cx).clone();
        let is_single = page_width(window) < SINGLE_BELOW;
        let status = services.macros.engine().err();
        let is_ready = status.is_none();
        let new = |id: &'static str, cx: &mut Context<Self>| {
            Button::new(id)
                .primary()
                .small()
                .icon(icon("plus", 14.0, tokens.on_accent))
                .words("New macro")
                .on_click(cx.listener(|this, _, window, cx| this.create(window, cx)))
        };
        let import = |id: &'static str, cx: &mut Context<Self>| {
            Button::new(id)
                .small()
                .tooltip("Copies the macros in ~/.config/pushie")
                .on_click(cx.listener(|this, _, window, cx| this.import(window, cx)))
        };
        let any_active = !self.active.is_empty();
        let mut page = PageScaffold::new(Self::TITLE);
        if any_active {
            page = page.action(
                Button::new("stop-all")
                    .outline()
                    .small()
                    .icon(icon("square", 12.0, tokens.text))
                    .words("Stop all")
                    .tooltip("Stop All Macros is also a command that can have a shortcut")
                    .on_click(cx.listener(|_, _, _, cx| {
                        if let Ok(engine) = Services::global(cx).macros.engine() {
                            engine.stop_all();
                        }
                    })),
            );
        }
        let is_empty = self.macros.is_empty();
        if is_ready && !is_empty && is_single && self.in_editor {
            page = page.action(
                Button::new("back")
                    .ghost()
                    .small()
                    .icon(icon("chevron-left", 14.0, tokens.text_secondary))
                    .words("All macros")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.in_editor = false;
                        this.list_focus.focus(window, cx);
                        cx.notify();
                    })),
            );
        } else if is_ready && !is_empty {
            let button = import("import", cx).ghost();
            page = page
                .action(if is_single {
                    button
                        .icon(icon("import", 16.0, tokens.text_secondary))
                        .accessibility_label("Import from pushie")
                } else {
                    button.words("Import from pushie")
                })
                .action(new("new-macro", cx));
        }

        let content = match status {
            Some(ServiceError::Starting(_)) => EmptyState::new(
                Self::ICON,
                "Macros are starting",
                "This takes a moment.",
            )
            .into_any_element(),
            Some(error) => {
                let text = match error {
                    ServiceError::Unavailable { problem, fix, .. } => {
                        fix.map_or(problem.clone(), |fix| format!("{problem} {fix}"))
                    }
                    error => editor::sentence(&error.to_string()),
                };
                EmptyState::new("triangle-alert", "Macros are not available", text)
                    .into_any_element()
            }
            None if is_empty => EmptyState::new(
                Self::ICON,
                "No macros yet",
                "A macro presses keys, types text, waits and runs commands, one step after the other, from a single shortcut.",
            )
            .action(
                div()
                    .flex()
                    .gap(u(8.0))
                    .child(import("import", cx).outline().words("Import from pushie"))
                    .child(new("new-macro", cx)),
            )
            .into_any_element(),
            None => {
                let list = self.render_list(window, cx);
                let editor = div().flex_1().min_w_0().h_full().children(self.editor.clone());
                if is_single && self.in_editor {
                    editor.into_any_element()
                } else if is_single {
                    list.into_any_element()
                } else {
                    div()
                        .size_full()
                        .flex()
                        .child(div().w(u(LIST_WIDTH)).flex_none().h_full().child(list))
                        .child(div().w(px(1.0)).h_full().flex_none().bg(tokens.separator))
                        .child(editor)
                        .into_any_element()
                }
            }
        };
        let notices = if is_ready {
            self.render_notices(cx)
        } else {
            Vec::new()
        };
        let on_undo = |redo: bool| {
            move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                // A text field of its own has its own history.
                let in_search = this.search.focus_handle(cx).is_focused(window);
                match &this.editor {
                    Some(editor) if !in_search => editor.update(cx, |editor, cx| {
                        if redo {
                            editor.redo(window, cx);
                        } else {
                            editor.undo(window, cx);
                        }
                    }),
                    _ => cx.propagate(),
                }
            }
        };
        let (undo, redo) = (on_undo(false), on_undo(true));
        div()
            .key_context("Macros")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &New, window, cx| this.create(window, cx)))
            .on_action(cx.listener(|this, _: &Search, window, cx| {
                this.in_editor = false;
                this.search
                    .update(cx, |search, cx| search.focus(window, cx));
                cx.notify();
            }))
            .on_action(cx.listener(move |this, _: &Undo, window, cx| undo(this, window, cx)))
            .on_action(cx.listener(move |this, _: &Redo, window, cx| redo(this, window, cx)))
            .on_action(cx.listener(|this, _: &TestRun, window, cx| {
                if let Some(editor) = &this.editor {
                    editor.update(cx, |editor, cx| editor.toggle_test(window, cx));
                }
            }))
            .size_full()
            .text_size(u(text::BODY))
            .text_color(tokens.text)
            .child(
                page.content(
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .children(notices)
                        .child(div().flex_1().min_h_0().child(content)),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_macros::ImportError;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    fn said(report: &ImportReport) -> (String, Vec<SharedString>, bool) {
        match summary_of(report) {
            Import::Done {
                text,
                details,
                failed,
            } => (text.to_string(), details, failed),
            Import::Running => unreachable!(),
        }
    }

    #[test]
    fn an_import_says_what_it_did() {
        let mut report = ImportReport {
            imported: Vec::new(),
            existing: Vec::new(),
            failed: Vec::new(),
        };
        assert_eq!(said(&report).0, "There was no macro to import.");
        report.existing.push(MacroId::new("a"));
        assert_eq!(said(&report).0, "Every macro of pushie is here already.");
        let notes = vec!["the volume is not used".to_owned()];
        report.imported.push((Macro::new("Talk"), notes));
        let (text, details, failed) = said(&report);
        assert_eq!(text, "Imported 1 macro from pushie. 1 was here already.");
        assert_eq!(details[0], "Talk: The volume is not used.");
        assert!(details[1].contains("quit it") && !failed);
        let error = ImportError::Source(pushie::PushieError::NotAMacro);
        report.failed.push(("/x/broken.yaml".into(), error));
        let (text, details, failed) = said(&report);
        assert!(text.ends_with("1 could not be read.") && failed);
        assert!(details[0].starts_with("broken.yaml: "), "{}", details[0]);
    }

    #[test]
    fn the_list_says_where_a_macro_works() {
        let mut apps = AppFilter::default();
        assert_eq!(apps_text(&apps), None);
        apps.deny = vec!["game".into()];
        assert_eq!(apps_text(&apps).as_deref(), Some("not in game"));
        apps.allow = vec!["kate".into(), "code".into()];
        assert_eq!(apps_text(&apps).as_deref(), Some("kate, code"));
    }
}
