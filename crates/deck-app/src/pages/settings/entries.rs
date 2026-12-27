//! The search engines, quick links and aliases of the palette: the list in the settings, and the
//! form for one of them, which the palette has as well.

use crate::services::{Services, sentence};
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{EntryMenu as _, does, icon};
use deck_core::fuzzy::fuzzy_match;
use deck_palette::PaletteSettings;
use deck_palette::engines::{self, SearchEngine};
use deck_palette::settings::{Alias, QuickLink};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::component::searchable_list::{SearchableListItem, SearchableVec};
use gpui_kit::component::select::{Select, SelectState};
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// The width of the labels of a form, in design pixels.
const LABELS: f32 = 88.0;

/// One of the lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EntryKind {
    Engine,
    Link,
    Alias,
}

/// An entry of one of the lists.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Entry {
    Engine(SearchEngine),
    Link(QuickLink),
    Alias(Alias),
}

impl EntryKind {
    /// The list that a setting holds, by its id.
    pub fn of(setting: &str) -> Option<Self> {
        Some(match setting {
            "palette.engines" => Self::Engine,
            "palette.quick_links" => Self::Link,
            "palette.aliases" => Self::Alias,
            _ => return None,
        })
    }

    const fn add(self) -> &'static str {
        match self {
            Self::Engine => "Add search engine",
            Self::Link => "Add quick link",
            Self::Alias => "Add alias",
        }
    }

    const fn fields(self) -> &'static [Field] {
        match self {
            Self::Engine => &[Field::Name, Field::Address, Field::Keyword],
            Self::Link => &[Field::Name, Field::Target, Field::Keyword],
            Self::Alias => &[Field::Alias],
        }
    }

    /// An entry to fill in.
    fn empty(self) -> Entry {
        match self {
            Self::Engine => Entry::Engine(SearchEngine::default()),
            Self::Link => Entry::Link(QuickLink::default()),
            Self::Alias => Entry::Alias(Alias::default()),
        }
    }

    fn list(self, settings: &PaletteSettings) -> Vec<Entry> {
        match self {
            Self::Engine => settings
                .engines
                .iter()
                .cloned()
                .map(Entry::Engine)
                .collect(),
            Self::Link => settings
                .quick_links
                .iter()
                .cloned()
                .map(Entry::Link)
                .collect(),
            Self::Alias => settings.aliases.iter().cloned().map(Entry::Alias).collect(),
        }
    }
}

/// A text of an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    Name,
    Address,
    Target,
    Keyword,
    Alias,
}

impl Field {
    const fn id(self) -> &'static str {
        match self {
            Self::Name => "entry-name",
            Self::Address | Self::Target => "entry-address",
            Self::Keyword => "entry-keyword",
            Self::Alias => "entry-alias",
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::Address => "Address",
            Self::Target => "Opens",
            Self::Keyword => "Keyword",
            Self::Alias => "Alias",
        }
    }

    const fn placeholder(self) -> &'static str {
        match self {
            Self::Name => "Required",
            Self::Address => "https://example.com/search?q={query}",
            Self::Target => "An address, or the path of a file or folder",
            Self::Keyword => "Optional",
            Self::Alias => "What to type",
        }
    }

    fn of(self, entry: &mut Entry) -> Option<&mut String> {
        Some(match (self, entry) {
            (Self::Name, Entry::Engine(engine)) => &mut engine.name,
            (Self::Name, Entry::Link(link)) => &mut link.name,
            (Self::Address, Entry::Engine(engine)) => &mut engine.url,
            (Self::Target, Entry::Link(link)) => &mut link.target,
            (Self::Keyword, Entry::Engine(engine)) => &mut engine.keyword,
            (Self::Keyword, Entry::Link(link)) => &mut link.keyword,
            (Self::Alias, Entry::Alias(alias)) => &mut alias.alias,
            _ => return None,
        })
    }
}

impl Entry {
    const fn kind(&self) -> EntryKind {
        match self {
            Self::Engine(_) => EntryKind::Engine,
            Self::Link(_) => EntryKind::Link,
            Self::Alias(_) => EntryKind::Alias,
        }
    }

    fn name(&self) -> &str {
        match self {
            Self::Engine(engine) => &engine.name,
            Self::Link(link) => &link.name,
            Self::Alias(alias) => &alias.alias,
        }
    }

    /// Puts it into the settings, in the place of `original` if that is still there. Says what is
    /// wrong with it otherwise, and then changes nothing.
    fn put(
        mut self,
        original: Option<&Self>,
        settings: &mut PaletteSettings,
    ) -> Result<(), String> {
        for field in self.kind().fields() {
            if let Some(text) = field.of(&mut self) {
                *text = text.trim().to_owned();
            }
        }
        let place = original.and_then(|original| {
            let list = self.kind().list(settings);
            list.iter().position(|entry| entry == original)
        });
        match self {
            Self::Engine(mut engine) => {
                if engine.id.is_empty() {
                    engine.id = free_id(&engine.name, settings);
                    // An engine that was removed while it was off may have left the id there.
                    settings.disabled_engines.retain(|id| *id != engine.id);
                }
                engine
                    .check()
                    .map_err(|error| sentence(&error.to_string()))?;
                unused_keyword(&engine.keyword, original, settings)?;
                set(&mut settings.engines, place, engine);
            }
            Self::Link(link) => {
                link.check().map_err(|error| sentence(&error.to_string()))?;
                let is_same = |(index, other): (usize, &QuickLink)| {
                    Some(index) != place && other.name.to_lowercase() == link.name.to_lowercase()
                };
                // The palette tells them apart by their names.
                if settings.quick_links.iter().enumerate().any(is_same) {
                    return Err(format!(
                        "There already is a quick link named \u{201c}{}\u{201d}.",
                        link.name
                    ));
                }
                unused_keyword(&link.keyword, original, settings)?;
                if let Some(Self::Link(before)) = original.filter(|_| place.is_some()) {
                    let (before, now) = (
                        format!("link:{}", before.name),
                        format!("link:{}", link.name),
                    );
                    let aliases = settings.aliases.iter_mut();
                    for alias in aliases.filter(|alias| alias.item == before) {
                        alias.item.clone_from(&now);
                    }
                }
                set(&mut settings.quick_links, place, link);
            }
            Self::Alias(alias) => {
                alias
                    .check()
                    .map_err(|error| sentence(&error.to_string()))?;
                if alias.item.is_empty() {
                    return Err("Choose what it stands for.".into());
                }
                let is_same = |(index, other): (usize, &Alias)| {
                    Some(index) != place && other.alias.to_lowercase() == alias.alias.to_lowercase()
                };
                if settings.aliases.iter().enumerate().any(is_same) {
                    return Err(format!(
                        "\u{201c}{}\u{201d} already stands for something else.",
                        alias.alias
                    ));
                }
                set(&mut settings.aliases, place, alias);
            }
        }
        Ok(())
    }

    /// Puts it back where it was removed from, unless its keyword was given away meanwhile.
    fn insert(self, index: usize, settings: &mut PaletteSettings) -> Result<(), String> {
        fn insert<T>(list: &mut Vec<T>, index: usize, entry: T) {
            list.insert(index.min(list.len()), entry);
        }
        match &self {
            Self::Engine(engine) if is_on(engine, settings) => {
                unused_keyword(&engine.keyword, None, settings)?;
            }
            Self::Link(link) => unused_keyword(&link.keyword, None, settings)?,
            Self::Engine(_) | Self::Alias(_) => {}
        }
        match self {
            Self::Engine(engine) => insert(&mut settings.engines, index, engine),
            Self::Link(link) => insert(&mut settings.quick_links, index, link),
            Self::Alias(alias) => insert(&mut settings.aliases, index, alias),
        }
        Ok(())
    }

    /// Takes it out, and says where it was.
    fn remove(&self, settings: &mut PaletteSettings) -> Option<usize> {
        let list = self.kind().list(settings);
        let index = list.iter().position(|entry| entry == self)?;
        match self {
            Self::Engine(_) => drop(settings.engines.remove(index)),
            Self::Link(_) => drop(settings.quick_links.remove(index)),
            Self::Alias(_) => drop(settings.aliases.remove(index)),
        }
        Some(index)
    }
}

fn set<T>(list: &mut Vec<T>, place: Option<usize>, entry: T) {
    match place {
        Some(index) => list[index] = entry,
        None => list.push(entry),
    }
}

/// An id for a new engine, like its name, that no other has.
fn free_id(name: &str, settings: &PaletteSettings) -> String {
    let words = name.split(|c: char| !c.is_alphanumeric());
    let words: Vec<String> = words
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect();
    let id = match words.join("-") {
        empty if empty.is_empty() => "engine".to_owned(),
        id => id,
    };
    if name.trim().is_empty() {
        // The check says that it needs a name.
        return id;
    }
    let taken = |id: &str| {
        let mut all = engines::builtin()
            .into_iter()
            .chain(settings.engines.clone());
        all.any(|engine| engine.id == id)
    };
    let mut free = id.clone();
    let mut number = 2;
    while taken(&free) {
        free = format!("{id}-{number}");
        number += 1;
    }
    free
}

/// The built-in engines that no engine of the user replaces.
fn builtin(settings: &PaletteSettings) -> Vec<SearchEngine> {
    let mut list = engines::builtin();
    list.retain(|engine| settings.engines.iter().all(|own| own.id != engine.id));
    list
}

fn is_on(engine: &SearchEngine, settings: &PaletteSettings) -> bool {
    !settings.disabled_engines.contains(&engine.id)
}

/// Turns an engine on or off. It stays off while something else has its keyword.
fn switch_engine(id: &str, on: bool, settings: &mut PaletteSettings) -> Result<(), String> {
    if on {
        let mut engines = builtin(settings)
            .into_iter()
            .chain(settings.engines.clone());
        let engine = engines.find(|engine| engine.id == id);
        if let Some(engine) = engine.filter(|engine| !is_on(engine, settings)) {
            unused_keyword(&engine.keyword, None, settings)
                .map_err(|error| format!("{} stays off. {error}", engine.name))?;
        }
    }
    settings.disabled_engines.retain(|other| other != id);
    if !on {
        settings.disabled_engines.push(id.to_owned());
    }
    Ok(())
}

/// Fails when an engine that is on or a link has this keyword, because only one of them would work.
fn unused_keyword(
    keyword: &str,
    original: Option<&Entry>,
    settings: &PaletteSettings,
) -> Result<(), String> {
    if keyword.is_empty() {
        return Ok(());
    }
    let engines = builtin(settings)
        .into_iter()
        .chain(settings.engines.clone());
    let engines = engines
        .filter(|engine| is_on(engine, settings))
        .map(Entry::Engine);
    let links = settings.quick_links.iter().cloned().map(Entry::Link);
    for other in engines.chain(links).filter(|other| Some(other) != original) {
        let used = match &other {
            Entry::Engine(engine) => &engine.keyword,
            Entry::Link(link) => &link.keyword,
            Entry::Alias(_) => continue,
        };
        if used.to_lowercase() == keyword.to_lowercase() {
            return Err(format!(
                "\u{201c}{keyword}\u{201d} already is the keyword of {}.",
                other.name()
            ));
        }
    }
    Ok(())
}

/// Something to choose, by its id.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Named {
    id: String,
    title: SharedString,
}

impl Named {
    fn new(id: impl Into<String>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
        }
    }
}

impl SearchableListItem for Named {
    type Value = String;

    fn title(&self) -> SharedString {
        self.title.clone()
    }

    fn value(&self) -> &String {
        &self.id
    }

    fn matches(&self, query: &str) -> bool {
        query.is_empty() || fuzzy_match(query, &self.title).is_some()
    }
}

/// What an alias can stand for, by the ids of the palette's rows.
fn targets(services: &Services) -> Vec<Named> {
    let commands = services.commands.list().into_iter();
    let commands = commands.filter(|command| !command.needs_args);
    let mut list: Vec<Named> = commands
        .map(|command| Named::new(format!("command:{}", command.id), command.title))
        .collect();
    let engine = services.finder.engine();
    let apps = engine.apps().get();
    list.extend(
        apps.iter()
            .map(|app| Named::new(format!("app:{}", app.id), app.name.clone())),
    );
    let settings = services.settings.get::<PaletteSettings>();
    list.extend(
        settings
            .quick_links
            .iter()
            .map(|link| Named::new(format!("link:{}", link.name), link.name.clone())),
    );
    let engines = builtin(&settings).into_iter().chain(settings.engines);
    list.extend(engines.map(|engine| {
        Named::new(
            format!("engine:{}", engine.id),
            format!("Search {}", engine.name),
        )
    }));
    list.extend(
        services
            .settings
            .all_descriptors()
            .into_iter()
            .map(|setting| {
                let section = crate::palette::section_title(&setting.section);
                let title = format!("{section}: {}", setting.title);
                Named::new(format!("setting:{}", setting.id), title)
            }),
    );
    list
}

type Choices = Entity<SelectState<SearchableVec<Named>>>;

/// How a form ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EntryFormEvent {
    /// The entry is in the settings.
    Saved,
    /// Nothing changed.
    Cancelled,
}

/// Edits one entry, or makes a new one.
pub(crate) struct EntryForm {
    entry: Entry,
    /// What is in the settings now; `None` for a new entry.
    original: Option<Entry>,
    fields: Vec<(Field, Entity<InputState>)>,
    /// The browser of a link, or what an alias stands for.
    choice: Option<Choices>,
    /// What an alias stands for, when that is not to be chosen.
    stands_for: Option<SharedString>,
    error: Option<SharedString>,
}

impl EventEmitter<EntryFormEvent> for EntryForm {}

impl EntryForm {
    /// A form for an entry of the settings.
    fn edit(entry: Entry, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut form = Self::build(entry.clone(), window, cx);
        form.original = Some(entry);
        form
    }

    /// A form for a link that leads here.
    pub fn link_to(target: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let link = QuickLink {
            target,
            ..QuickLink::default()
        };
        Self::build(Entry::Link(link), window, cx)
    }

    /// A form for the short name of a row of the palette. If it has one, that is changed.
    pub fn alias_of(
        row: &str,
        title: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let settings = Services::global(cx).settings.get::<PaletteSettings>();
        let present = settings.aliases.into_iter().find(|alias| alias.item == row);
        let original = present.clone().map(Entry::Alias);
        let alias = present.unwrap_or_else(|| Alias {
            alias: String::new(),
            item: row.to_owned(),
        });
        let mut form = Self::build(Entry::Alias(alias), window, cx);
        form.original = original;
        form.choice = None;
        form.stands_for = Some(title);
        form
    }

    fn build(mut entry: Entry, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut fields = Vec::new();
        for field in entry.kind().fields() {
            let text = field.of(&mut entry).cloned().unwrap_or_default();
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(field.placeholder())
                    .default_value(text)
            });
            cx.subscribe_in(&input, window, |this, _, event, _, cx| match event {
                InputEvent::PressEnter { .. } => this.save(cx),
                InputEvent::Change if this.error.take().is_some() => cx.notify(),
                _ => {}
            })
            .detach();
            fields.push((*field, input));
        }
        if let Some((_, first)) = fields.first() {
            first.update(cx, |input, cx| input.select_all(window, cx));
        }
        let services = Services::global(cx).clone();
        let choices = match &entry {
            Entry::Engine(_) => None,
            Entry::Link(link) => {
                let browsers = services.finder.engine().browsers().get();
                let mut list = vec![Named::new("", "Default browser")];
                let known = browsers.iter();
                list.extend(
                    known.map(|browser| Named::new(browser.id.to_string(), browser.name.clone())),
                );
                let id = link.browser.as_ref().map(ToString::to_string);
                Some((list, id.unwrap_or_default(), false))
            }
            Entry::Alias(alias) => Some((targets(&services), alias.item.clone(), true)),
        };
        let choice = choices.map(|(mut list, chosen, searchable)| {
            // One that is gone still shows.
            if !chosen.is_empty() && list.iter().all(|item| item.id != chosen) {
                list.push(Named::new(chosen.clone(), chosen.clone()));
            }
            cx.new(|cx| {
                let mut state = SelectState::new(SearchableVec::new(list), None, window, cx)
                    .searchable(searchable);
                state.set_selected_value(&chosen, window, cx);
                state
            })
        });
        Self {
            entry,
            original: None,
            fields,
            choice,
            stands_for: None,
            error: None,
        }
    }

    /// Whatever wants to type first gets the keyboard with this.
    pub fn first_focus(&self, cx: &App) -> Option<FocusHandle> {
        self.fields.first().map(|(_, input)| input.focus_handle(cx))
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let mut entry = self.entry.clone();
        for (field, input) in &self.fields {
            if let Some(text) = field.of(&mut entry) {
                *text = input.read(cx).value().to_string();
            }
        }
        if let Some(choice) = &self.choice {
            let chosen = choice.read(cx).selected_value().cloned();
            let chosen = chosen.filter(|id| !id.is_empty());
            match &mut entry {
                Entry::Link(link) => link.browser = chosen.map(Into::into),
                Entry::Alias(alias) => alias.item = chosen.unwrap_or_default(),
                Entry::Engine(_) => {}
            }
        }
        let original = self.original.as_ref();
        match change(cx, |settings| entry.put(original, settings)) {
            Ok(()) => cx.emit(EntryFormEvent::Saved),
            Err(error) => {
                self.error = Some(error.into());
                cx.notify();
            }
        }
    }
}

/// Changes the settings of the palette, or leaves them and says why.
fn change<T>(
    cx: &App,
    change: impl FnOnce(&mut PaletteSettings) -> Result<T, String>,
) -> Result<T, String> {
    let mut result = Err(String::new());
    let store = &Services::global(cx).settings;
    let stored = store.update::<PaletteSettings>(|settings| result = change(settings));
    let result = result?;
    stored.map_err(|error| sentence(&error.to_string()))?;
    Ok(result)
}

fn small_button(id: &'static str, label: &'static str) -> Button {
    Button::new(id)
        .small()
        .accessibility_label(label)
        .child(div().text_size(u(text::BODY)).child(label))
}

impl Render for EntryForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens();
        let row = |label: &'static str, control: AnyElement| {
            div()
                .flex()
                .items_center()
                .gap(u(12.0))
                .child(
                    div()
                        .w(u(LABELS))
                        .flex_none()
                        .text_color(tokens.text_secondary)
                        .child(label),
                )
                .child(div().flex_1().min_w_0().child(control))
        };
        let fields = self.fields.iter().map(|(field, input)| {
            let input = Input::new(input)
                .id(field.id())
                .aria_label(field.label())
                .text_size(u(text::BODY));
            row(field.label(), input.into_any_element())
        });
        let label = match self.entry {
            Entry::Alias(_) => "Stands for",
            _ => "Browser",
        };
        let choice = self.choice.as_ref().map(|choice| {
            let select = Select::new(choice)
                .id("entry-choice")
                .accessibility_label(label)
                .placeholder("Choose\u{2026}")
                .search_placeholder("Search")
                .text_size(u(text::BODY));
            row(label, select.into_any_element())
        });
        let stands_for = (self.stands_for.clone())
            .map(|title| row(label, div().truncate().child(title).into_any_element()));
        let hint = match self.entry {
            Entry::Engine(_) => {
                "{query} is what you search for. Type the keyword and a space to use this engine."
            }
            Entry::Link(_) => {
                "Type the keyword to open it. {query} in the address is replaced by what follows."
            }
            Entry::Alias(_) => "Typing exactly this puts it on top of the palette.",
        };
        div()
            .id("entry-form")
            .test_support()
            .w_full()
            .flex()
            .flex_col()
            .gap(u(8.0))
            .p(u(12.0))
            .text_size(u(text::BODY))
            .line_height(u(20.0))
            .text_color(tokens.text)
            .children(fields)
            .children(choice)
            .children(stands_for)
            .child(div().text_color(tokens.text_tertiary).child(hint))
            .when_some(self.error.clone(), |this, error| {
                this.child(
                    div()
                        .id("entry-error")
                        .role(Role::Alert)
                        .aria_label(error.clone())
                        .test_support()
                        .text_color(tokens.danger)
                        .child(error),
                )
            })
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(u(8.0))
                    .child(
                        small_button("entry-cancel", "Cancel")
                            .ghost()
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(EntryFormEvent::Cancelled);
                            })),
                    )
                    .child(
                        small_button("entry-save", "Save")
                            .primary()
                            .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                    ),
            )
    }
}

/// The form that is open in a list.
struct Open {
    /// The entry it changes; `None` for a new one.
    entry: Option<Entry>,
    form: Entity<EntryForm>,
}

/// The entries of one of the lists, in the settings.
pub(super) struct EntryList {
    kind: EntryKind,
    open: Option<Open>,
    /// The entry removed last and its place, to put it back.
    removed: Option<(usize, Entry)>,
    error: Option<SharedString>,
    add: FocusHandle,
}

impl EntryList {
    pub fn new(kind: EntryKind, cx: &mut Context<Self>) -> Self {
        Self {
            kind,
            open: None,
            removed: None,
            error: None,
            add: cx.focus_handle(),
        }
    }

    /// Gives the keyboard to the button that adds an entry.
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.add.focus(window, cx);
    }

    fn edit(&mut self, entry: Option<Entry>, window: &mut Window, cx: &mut Context<Self>) {
        self.removed = None;
        self.error = None;
        let form = cx.new(|cx| match entry.clone() {
            Some(entry) => EntryForm::edit(entry, window, cx),
            None => EntryForm::build(self.kind.empty(), window, cx),
        });
        cx.subscribe_in(&form, window, |this, _, _, window, cx| {
            this.open = None;
            this.focus(window, cx);
            cx.notify();
        })
        .detach();
        if let Some(focus) = form.read(cx).first_focus(cx) {
            focus.focus(window, cx);
        }
        self.open = Some(Open { entry, form });
        cx.notify();
    }

    fn apply(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut PaletteSettings) -> Result<(), String>,
    ) {
        self.error = self::change(cx, change).err().map(Into::into);
        cx.notify();
    }

    fn remove(&mut self, entry: &Entry, cx: &mut Context<Self>) {
        let mut index = None;
        self.apply(cx, |settings| {
            index = entry.remove(settings);
            Ok(())
        });
        if self.error.is_none() {
            self.removed = index.map(|index| (index, entry.clone()));
        }
    }

    fn undo(&mut self, cx: &mut Context<Self>) {
        if let Some((index, entry)) = self.removed.take() {
            self.apply(cx, |settings| entry.clone().insert(index, settings));
            if self.error.is_some() {
                self.removed = Some((index, entry));
            }
        }
    }

    fn switch(&mut self, id: &str, on: bool, cx: &mut Context<Self>) {
        self.apply(cx, |settings| switch_engine(id, on, settings));
    }

    fn row(
        &self,
        entry: &Entry,
        targets: &[Named],
        settings: &PaletteSettings,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let form = self
            .open
            .as_ref()
            .and_then(|open| (open.entry.as_ref() == Some(entry)).then(|| open.form.clone()));
        if let Some(form) = form {
            return self.framed(form, cx);
        }
        let tokens = cx.tokens();
        let title = SharedString::from(entry.name().to_owned());
        let (detail, keyword) = match entry {
            Entry::Engine(engine) => (engine.url.clone(), engine.keyword.clone()),
            Entry::Link(link) => (link.target.clone(), link.keyword.clone()),
            Entry::Alias(alias) => {
                let target = targets.iter().find(|target| target.id == alias.item);
                let title = target.map(|target| target.title.to_string());
                let gone = || format!("{} (not found now)", alias.item);
                (title.unwrap_or_else(gone), String::new())
            }
        };
        let (switch, own) = match entry {
            Entry::Engine(engine) => {
                let id = engine.id.clone();
                let switch = Switch::new(SharedString::from(format!("engine-{id}")))
                    .checked(is_on(engine, settings))
                    .accessibility_label(title.clone())
                    .on_change(cx.listener(move |this, on: &bool, _, cx| {
                        this.switch(&id, *on, cx);
                    }));
                (Some(switch), settings.engines.contains(engine))
            }
            _ => (None, true),
        };
        let color = tokens.text_secondary;
        let buttons = own.then(|| {
            let button = |id: &str, name: &'static str| {
                Button::new(SharedString::from(format!("{id}-{title}")))
                    .ghost()
                    .small()
                    .icon(icon(name, 14.0, color))
            };
            let (edited, removed) = (entry.clone(), entry.clone());
            div()
                .flex_none()
                .flex()
                .child(
                    button("edit", "pencil")
                        .tooltip("Edit")
                        .accessibility_label(format!("Edit {title}"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.edit(Some(edited.clone()), window, cx);
                        })),
                )
                .child(
                    button("remove", "trash")
                        .tooltip("Remove")
                        .accessibility_label(format!("Remove {title}"))
                        .on_click(cx.listener(move |this, _, _, cx| this.remove(&removed, cx))),
                )
        });
        let (of, engine) = (
            entry.clone(),
            match entry {
                Entry::Engine(engine) => Some((engine.id.clone(), is_on(engine, settings))),
                _ => None,
            },
        );
        div()
            .id(SharedString::from(format!("entry-{title}")))
            .test_support()
            .min_h(u(36.0))
            .flex()
            .items_center()
            .gap(u(12.0))
            .child(
                div()
                    .flex_none()
                    .max_w(relative(0.4))
                    .truncate()
                    .child(title.clone()),
            )
            .when(!keyword.is_empty(), |this| {
                this.child(
                    div()
                        .flex_none()
                        .px(u(6.0))
                        .rounded(px(radius::CONTROL))
                        .bg(tokens.hovered)
                        .text_color(tokens.text_secondary)
                        .child(keyword),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(tokens.text_tertiary)
                    .child(detail),
            )
            .children(buttons)
            .children(switch)
            .entry_menu_of(
                cx.weak_entity(),
                None,
                |_, _, _| {},
                move |list, menu, _, _| {
                    let menu = match engine.clone() {
                        Some((id, on)) => {
                            let item = PopupMenuItem::new(if on { "Turn off" } else { "Turn on" });
                            menu.item(does(list, item, move |this, _, cx| {
                                this.switch(&id, !on, cx);
                            }))
                        }
                        None => menu,
                    };
                    if !own {
                        return menu;
                    }
                    let (edited, removed) = (of.clone(), of.clone());
                    let edit = PopupMenuItem::new("Edit");
                    let remove = PopupMenuItem::new("Remove").danger();
                    menu.item(does(list, edit, move |this, window, cx| {
                        this.edit(Some(edited.clone()), window, cx);
                    }))
                    .separator()
                    .item(does(list, remove, move |this, _, cx| {
                        this.remove(&removed, cx)
                    }))
                },
            )
            .into_any_element()
    }

    fn framed(&self, form: Entity<EntryForm>, cx: &App) -> AnyElement {
        div()
            .my(u(4.0))
            .border_1()
            .border_color(cx.tokens().separator)
            .rounded(px(radius::CONTROL))
            .child(form)
            .into_any_element()
    }
}

impl Render for EntryList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let services = Services::global(cx).clone();
        let settings = services.settings.get::<PaletteSettings>();
        let mut entries = Vec::new();
        let mut names = Vec::new();
        match self.kind {
            EntryKind::Engine => {
                entries.extend(builtin(&settings).into_iter().map(Entry::Engine));
            }
            EntryKind::Link => {}
            EntryKind::Alias if settings.aliases.is_empty() => {}
            EntryKind::Alias => names = targets(&services),
        }
        entries.extend(self.kind.list(&settings));
        let rows: Vec<_> = entries
            .iter()
            .map(|entry| self.row(entry, &names, &settings, cx))
            .collect();
        let added = self.open.as_ref().filter(|open| open.entry.is_none());
        let added = added.map(|open| self.framed(open.form.clone(), cx));
        let tokens = cx.tokens();
        let color = tokens.text_secondary;
        let removed = self.removed.as_ref().map(|(_, entry)| {
            div()
                .id("entry-removed")
                .role(Role::Status)
                .aria_label(format!("Removed {}", entry.name()))
                .test_support()
                .flex()
                .items_center()
                .gap(u(8.0))
                .text_color(tokens.text_secondary)
                .child(format!("Removed \u{201c}{}\u{201d}.", entry.name()))
                .child(
                    small_button("entry-undo", "Undo")
                        .ghost()
                        .on_click(cx.listener(|this, _, _, cx| this.undo(cx))),
                )
        });
        div()
            .w_full()
            .flex()
            .flex_col()
            .children(rows)
            .children(added)
            .when_some(self.error.clone(), |this, error| {
                this.child(
                    div()
                        .id("entries-error")
                        .role(Role::Alert)
                        .aria_label(error.clone())
                        .test_support()
                        .text_color(tokens.danger)
                        .child(error),
                )
            })
            .children(removed)
            .when(
                self.open.as_ref().is_none_or(|open| open.entry.is_some()),
                |this| {
                    this.child(
                        div().flex().pt(u(4.0)).child(
                            small_button("entry-add", self.kind.add())
                                .outline()
                                .track_focus(&self.add)
                                .icon(icon("plus", 14.0, color))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.edit(None, window, cx);
                                })),
                        ),
                    )
                },
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    fn link(name: &str, keyword: &str) -> Entry {
        Entry::Link(QuickLink {
            name: name.into(),
            target: " https://docs.rs/{query} ".into(),
            keyword: keyword.into(),
            ..QuickLink::default()
        })
    }

    #[test]
    fn entries_do_not_get_in_each_others_way() {
        let mut settings = PaletteSettings::default();
        link("Docs", "d").put(None, &mut settings).unwrap();
        assert_eq!(settings.quick_links[0].target, "https://docs.rs/{query}");
        let error = link("docs", "").put(None, &mut settings).unwrap_err();
        assert!(error.contains("already is a quick link"), "{error}");
        let error = link("Other", "G").put(None, &mut settings).unwrap_err();
        assert!(error.contains("keyword of Google"), "{error}");
        // One that is off has given its keyword up.
        settings.disabled_engines.push("google".into());
        link("Other", "G").put(None, &mut settings).unwrap();

        let engine = |name: &str| {
            Entry::Engine(SearchEngine {
                id: String::new(),
                ..SearchEngine::new("", name, "", "https://x.org/?q={query}")
            })
        };
        engine("Google").put(None, &mut settings).unwrap();
        engine("Google").put(None, &mut settings).unwrap();
        let ids: Vec<_> = settings.engines.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["google-2", "google-3"], "the built-in one stays");
        assert!(engine(" ").put(None, &mut settings).is_err());
        assert_eq!(settings.engines.len(), 2);
    }

    #[test]
    fn an_alias_follows_a_link_that_is_renamed() {
        let mut settings = PaletteSettings::default();
        link("Docs", "d").put(None, &mut settings).unwrap();
        let alias = Entry::Alias(Alias {
            alias: "x".into(),
            item: "link:Docs".into(),
        });
        alias.clone().put(None, &mut settings).unwrap();
        let error = alias.put(None, &mut settings).unwrap_err();
        assert!(error.contains("already stands for"), "{error}");
        let before = Entry::Link(settings.quick_links[0].clone());
        // Its own keyword is no obstacle.
        link("Crates", "d")
            .put(Some(&before), &mut settings)
            .unwrap();
        assert_eq!(settings.quick_links.len(), 1);
        assert_eq!(settings.aliases[0].item, "link:Crates");
    }

    #[test]
    fn a_removed_entry_comes_back_to_its_place() {
        let mut settings = PaletteSettings::default();
        for name in ["a", "b", "c"] {
            link(name, "").put(None, &mut settings).unwrap();
        }
        let before = settings.clone();
        let removed = Entry::Link(settings.quick_links[1].clone());
        let index = removed.remove(&mut settings).unwrap();
        assert_eq!(settings.quick_links.len(), 2);
        assert_eq!(removed.remove(&mut settings), None);
        removed.insert(index, &mut settings).unwrap();
        assert_eq!(settings, before);
    }

    #[test]
    fn an_engine_stays_off_while_its_keyword_is_taken() {
        let mut settings = PaletteSettings::default();
        switch_engine("google", false, &mut settings).unwrap();
        link("Docs", "g").put(None, &mut settings).unwrap();
        let before = settings.clone();
        let error = switch_engine("google", true, &mut settings).unwrap_err();
        assert!(error.contains("Google stays off"), "{error}");
        assert!(error.contains("keyword of Docs"), "{error}");
        assert_eq!(settings, before);

        // Free again, and then the link cannot come back with it.
        let docs = Entry::Link(settings.quick_links[0].clone());
        docs.remove(&mut settings).unwrap();
        switch_engine("google", true, &mut settings).unwrap();
        assert!(settings.disabled_engines.is_empty());
        let error = docs.insert(0, &mut settings).unwrap_err();
        assert!(error.contains("keyword of Google"), "{error}");
        assert!(settings.quick_links.is_empty());
    }

    #[test]
    fn a_new_engine_is_on() {
        let mut settings = PaletteSettings::default();
        let engine = || {
            Entry::Engine(SearchEngine::new(
                "",
                "Example",
                "ex",
                "https://x.org/?q={query}",
            ))
        };
        engine().put(None, &mut settings).unwrap();
        let first = settings.engines[0].clone();
        switch_engine(&first.id, false, &mut settings).unwrap();
        let first = Entry::Engine(first);
        let index = first.remove(&mut settings).unwrap();
        // Put back, it is off as before.
        first.clone().insert(index, &mut settings).unwrap();
        assert_eq!(settings.disabled_engines, ["example"]);
        first.remove(&mut settings).unwrap();
        engine().put(None, &mut settings).unwrap();
        assert_eq!(settings.engines[0].id, "example");
        assert!(is_on(&settings.engines[0], &settings));
    }
}
