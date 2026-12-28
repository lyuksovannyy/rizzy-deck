//! The list of music providers, the sites that a song can be opened on: which are on, their order, the
//! default, and the form that changes one or adds one of the user's own.

use crate::assets::Mark;
use crate::builtin_keys::{self, BuiltinKey};
use crate::palette::{RowIcon, row_icon};
use crate::services::songs::{self, DEFAULT_PROVIDER};
use crate::services::{Services, sentence};
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::picker::{Choice, Picker, PickerEvent, picker_button};
use crate::ui::{
    ActionTooltip as _, DISABLED, EntryMenu as _, FieldMenu as _, Named as _, ROW_INSET,
    RevealOnTab as _, Switch, does, icon, keyed_danger, keyed_item, mark_icon, row_frame,
};
use deck_palette::Icon;
use deck_songs::{
    Listed, MusicProvider, Origin, ProviderError, RemovedProvider, Song, SongSettings,
};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::HashMap;

actions!(
    music_providers,
    [
        /// Selects the provider above.
        PreviousProvider,
        /// Selects the provider below.
        NextProvider,
        /// Opens the form of the provider.
        EditProvider,
        /// Turns the provider on or off.
        ToggleProvider,
        /// Adds a copy of the provider.
        DuplicateProvider,
        /// Moves the provider up.
        MoveUp,
        /// Moves the provider down.
        MoveDown,
        /// Removes the provider, if it is the user's own.
        RemoveProvider,
        /// Takes the last removal or reset back.
        Undo,
    ]
);

/// The key context of a row. The form is in none, so that its fields get every key.
const CONTEXT: &str = "MusicProvider";

/// The width of the labels of the form, in design pixels.
const LABELS: f32 = 88.0;
/// The least room for an address in a row, in design pixels. With less there is none.
const MIN_ADDRESS: f32 = 96.0;
const LINE: f32 = 20.0;

const RESET_ALL: &str = "Reset Built-in Providers";

/// The icons that are offered, with a name for each. Any other can be typed.
const ICONS: [(&str, &str); 28] = [
    ("music", "Note"),
    ("music-2", "Eighth note"),
    ("music-3", "Quarter note"),
    ("music-4", "Two notes"),
    ("circle-play", "Play in a circle"),
    ("square-play", "Play in a square"),
    ("audio-lines", "Sound bars"),
    ("audio-waveform", "Wave"),
    ("disc-3", "Record"),
    ("disc-album", "Album"),
    ("list-music", "Playlist"),
    ("mic-vocal", "Microphone"),
    ("headphones", "Headphones"),
    ("radio", "Radio"),
    ("speaker", "Loudspeaker"),
    ("guitar", "Guitar"),
    ("piano", "Piano"),
    ("drum", "Drum"),
    ("cloud", "Cloud"),
    ("apple", "Apple"),
    ("shopping-bag", "Shopping bag"),
    ("library", "Library"),
    ("tv", "TV"),
    ("globe", "Globe"),
    ("search", "Magnifying glass"),
    ("heart", "Heart"),
    ("star", "Star"),
    ("flame", "Flame"),
];

pub(super) fn bind_keys(cx: &mut App) {
    let context = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("up", PreviousProvider, context),
        KeyBinding::new("down", NextProvider, context),
        builtin_keys::EDIT_PROVIDER.bind(EditProvider, context, cx),
        builtin_keys::TOGGLE_PROVIDER.bind(ToggleProvider, context, cx),
        builtin_keys::DUPLICATE_PROVIDER.bind(DuplicateProvider, context, cx),
        builtin_keys::MOVE_PROVIDER_UP.bind(MoveUp, context, cx),
        builtin_keys::MOVE_PROVIDER_DOWN.bind(MoveDown, context, cx),
        builtin_keys::REMOVE_PROVIDER.bind(RemoveProvider, context, cx),
        builtin_keys::UNDO_PROVIDER.bind(Undo, context, cx),
    ]);
}

fn settings(cx: &App) -> SongSettings {
    Services::global(cx).settings.get()
}

/// What to say about the setting with the default provider, while songs open in another one.
pub(super) fn note(setting: &str, cx: &App) -> Option<SharedString> {
    if setting != DEFAULT_PROVIDER {
        return None;
    }
    stand_in(&settings(cx)).map(Into::into)
}

fn stand_in(settings: &SongSettings) -> Option<String> {
    let Some(opens_in) = settings.opens_in() else {
        return Some("All music providers are off. Turn one on in the list below.".to_owned());
    };
    if opens_in.id == settings.default_provider {
        return None;
    }
    let mut listed = settings.listed().into_iter();
    let chosen = listed.find(|listed| listed.provider.id == settings.default_provider);
    let why = match chosen {
        Some(Listed {
            is_on: false,
            provider,
            ..
        }) => format!("{} is off", provider.name),
        Some(Listed { provider, .. }) => format!("{} cannot be used as it is", provider.name),
        None => "The one that was chosen is gone".to_owned(),
    };
    Some(format!("{why}, so songs open in {}.", opens_in.name))
}

/// A song to show what an address becomes. It has a slash, which not every site takes.
fn example() -> Song {
    Song::new("Thunderstruck", "AC/DC")
}

/// How an icon of a provider is drawn; `None` if there is no such icon.
fn drawn(name: &str) -> Option<RowIcon> {
    match row_icon(Icon::parse(name).as_ref(), "") {
        RowIcon::Named(name) if name.is_empty() => None,
        found => Some(found),
    }
}

/// The mark of a provider, if there is a drawing of it.
fn mark_of(provider: &MusicProvider) -> Option<Mark> {
    provider.mark().and_then(Mark::of)
}

/// The mark of a built-in provider in its own color, or else its icon in this one, as it is drawn everywhere.
pub(crate) fn provider_icon(provider: &MusicProvider, color: Hsla, cx: &App) -> AnyElement {
    if let Some(mark) = mark_of(provider) {
        return mark_icon(mark, 16.0, cx).into_any_element();
    }
    let slot = div().size(u(16.0)).flex_none();
    match drawn(provider.icon_name()) {
        Some(RowIcon::Named(name) | RowIcon::Tinted(name, _)) => {
            icon(&name, 16.0, color).into_any_element()
        }
        Some(RowIcon::File(path)) => img(path).size(u(16.0)).flex_none().into_any_element(),
        Some(RowIcon::Emoji(emoji)) => slot
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .child(emoji)
            .into_any_element(),
        None => icon("music", 16.0, color).into_any_element(),
    }
}

/// How the form ends.
enum FormEvent {
    /// The provider with this id is in the settings.
    Saved(String),
    Cancelled,
}

/// Changes a provider, or makes a new one.
struct ProviderForm {
    /// As it was; without an id if it is new.
    provider: MusicProvider,
    name: Entity<InputState>,
    address: Entity<InputState>,
    icon: String,
    picker: Option<Entity<Picker>>,
    error: Option<SharedString>,
}

impl EventEmitter<FormEvent> for ProviderForm {}

impl ProviderForm {
    fn new(provider: MusicProvider, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut field = |placeholder: &'static str, text: &str| {
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .default_value(text.to_owned())
            });
            cx.subscribe_in(&input, window, |this, _, event, _, cx| match event {
                InputEvent::PressEnter { .. } => this.save(cx),
                InputEvent::Change => {
                    this.error = None;
                    // The example follows.
                    cx.notify();
                }
                _ => {}
            })
            .detach();
            input
        };
        let name = field("Required", &provider.name);
        let address = field("https://example.com/search?q={query}", &provider.url);
        name.update(cx, |input, cx| {
            input.select_all(window, cx);
            input.focus(window, cx);
        });
        Self {
            icon: provider.icon_name().to_owned(),
            provider,
            name,
            address,
            picker: None,
            error: None,
        }
    }

    /// The provider as it is typed.
    fn typed(&self, cx: &App) -> MusicProvider {
        let is_as_before = self.icon == self.provider.icon_name();
        MusicProvider {
            name: self.name.read(cx).value().to_string(),
            url: self.address.read(cx).value().trim().to_owned(),
            icon: match is_as_before {
                true => self.provider.icon.clone(),
                false => Some(self.icon.clone()),
            },
            ..self.provider.clone()
        }
    }

    /// What the address makes of the example, or what is wrong with it.
    fn example(&self, cx: &App) -> Option<Result<String, ProviderError>> {
        let mut provider = self.typed(cx);
        if provider.url.is_empty() {
            return None;
        }
        // Only the address counts here.
        provider.name = "x".to_owned();
        provider.song_url = None;
        let checked = provider.check();
        Some(checked.map(|()| provider.search_link(&example())))
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let provider = self.typed(cx);
        let store = Services::global(cx).settings.clone();
        let put = songs::change(&store, |songs| songs.put(provider));
        let error = match put {
            Ok(Ok(id)) => return cx.emit(FormEvent::Saved(id)),
            Ok(Err(error)) => error.to_string(),
            Err(error) => error.to_string(),
        };
        self.error = Some(sentence(&error).into());
        cx.notify();
    }

    /// Opens the example in the browser.
    fn try_it(&mut self, cx: &mut Context<Self>) {
        let Some(Ok(url)) = self.example(cx) else {
            return;
        };
        let finder = Services::global(cx).finder.clone();
        let opened = cx.background_spawn(async move { songs::open(&finder, url) });
        cx.spawn(async move |this, cx| {
            if let Err(error) = opened.await {
                // Fails when the form is gone.
                let _ = this.update(cx, |this, cx| {
                    this.error = Some(format!("The address could not be opened. {error}").into());
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn choose_icon(&mut self, name: &str, cx: &mut Context<Self>) {
        match drawn(name) {
            Some(_) => {
                self.icon = name.to_owned();
                self.error = None;
            }
            None => {
                self.error = Some(
                    format!(
                        "There is no icon named \u{201c}{name}\u{201d}. Choose one from the list or \
                         type an emoji."
                    )
                    .into(),
                );
            }
        }
        cx.notify();
    }

    fn open_picker(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        if !open {
            self.picker = None;
            return;
        }
        let choice = |(name, title): (&str, &'static str)| Choice {
            id: name.to_owned(),
            title: title.into(),
            icon: name.to_owned().into(),
            ..Choice::default()
        };
        let choices = ICONS.into_iter().map(choice).collect();
        let picker = cx.new(|cx| {
            Picker::new("Search, or type an emoji", choices, window, cx).with_free_text("Use")
        });
        cx.subscribe_in(&picker, window, |this, _, event, _, cx| {
            this.picker = None;
            if let PickerEvent::Chosen(name) = event {
                this.choose_icon(name, cx);
            }
            cx.notify();
        })
        .detach();
        self.picker = Some(picker);
    }

    fn icon_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let provider = self.typed(cx);
        let known = ICONS.iter().find(|(name, _)| *name == self.icon);
        let title = match (mark_of(&provider), known) {
            (Some(_), _) => "Its own mark".to_owned(),
            (None, Some((_, title))) => (*title).to_owned(),
            (None, None) => self.icon.clone(),
        };
        let this = cx.weak_entity();
        picker_button(
            "provider-icons",
            Button::new("provider-icon")
                .outline()
                .small()
                .accessibility_label(format!("Icon: {title}"))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(u(8.0))
                        .text_size(u(text::BODY))
                        .child(provider_icon(&provider, tokens.text_secondary, cx))
                        .child(title)
                        .child(icon("chevron-down", 12.0, tokens.text_tertiary)),
                ),
            self.picker.clone(),
            move |open, window, cx| {
                // Fails when the form is gone.
                let _ = this.update(cx, |form, cx| form.open_picker(open, window, cx));
            },
            cx,
        )
    }
}

impl Render for ProviderForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let example = self.example(cx);
        let icons = self.icon_button(cx);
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
        let field = |id: &'static str, label: &'static str, input: &Entity<InputState>| {
            let input = Input::new(input)
                .id(id)
                .aria_label(label)
                .text_size(u(text::BODY));
            // The setting around the list has a menu, too.
            row(
                label,
                div().keeps_field_menu().child(input).into_any_element(),
            )
        };
        let can_try = matches!(example, Some(Ok(_)));
        let example = example.map(|example| match example {
            Ok(url) => format!("AC/DC, Thunderstruck: {url}"),
            Err(problem) => sentence(&problem.to_string()),
        });
        div()
            .id("provider-form")
            .role(Role::Group)
            .aria_label(match self.provider.id.is_empty() {
                true => "New music provider".to_owned(),
                false => format!("Edit {}", self.provider.name),
            })
            .test_support()
            .my(u(4.0))
            .w_full()
            .flex()
            .flex_col()
            .gap(u(8.0))
            .p(u(12.0))
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(tokens.separator)
            .text_size(u(text::BODY))
            .line_height(u(LINE))
            .text_color(tokens.text)
            .child(field("provider-name", "Name", &self.name))
            .child(field("provider-address", "Address", &self.address))
            .child(
                div()
                    .pl(u(LABELS + 12.0))
                    .flex()
                    .flex_col()
                    .text_size(u(text::SMALL))
                    .line_height(u(16.0))
                    .text_color(tokens.text_tertiary)
                    .child("{query} is the artist and the title. {artist} and {title} also work.")
                    .children(example.map(|example| {
                        div()
                            .id("provider-example")
                            .role(Role::Label)
                            .aria_label(example.clone())
                            .test_support()
                            .text_color(tokens.text_secondary)
                            .child(example)
                    })),
            )
            .child(row("Icon", div().flex().child(icons).into_any_element()))
            .when_some(self.error.clone(), |this, error| {
                this.child(
                    div()
                        .id("provider-error")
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
                    .flex_wrap()
                    .items_center()
                    .gap(u(8.0))
                    .child(
                        Button::new("provider-try")
                            .outline()
                            .small()
                            .disabled(!can_try)
                            .icon(icon("external-link", 14.0, tokens.text_secondary))
                            .named("Try It")
                            .tooltip("Search for AC/DC, Thunderstruck in your browser")
                            .on_click(cx.listener(|this, _, _, cx| this.try_it(cx))),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("provider-cancel")
                            .ghost()
                            .small()
                            .named("Cancel")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(FormEvent::Cancelled))),
                    )
                    .child(
                        Button::new("provider-save")
                            .primary()
                            .small()
                            .named("Save")
                            .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                    ),
            )
    }
}

/// A change that can be taken back.
struct Before {
    /// What happened, as a sentence.
    what: String,
    change: Change,
}

enum Change {
    Removed(RemovedProvider),
    /// A built-in provider as the user had changed it.
    Reset(MusicProvider),
    /// The settings before all built-in providers were reset.
    ResetAll(Box<SongSettings>),
}

/// The list; see the module.
pub(super) struct ProviderList {
    /// The provider that was selected last, by its id.
    current: Option<String>,
    /// The keyboard goes from row to row, so that the page scrolls along.
    rows: HashMap<String, FocusHandle>,
    /// The form, with the id of the provider that it stands in place of; none for a new one.
    form: Option<(Option<String>, Entity<ProviderForm>)>,
    before: Option<Before>,
    error: Option<SharedString>,
}

/// A provider that is dragged to another place.
#[derive(Clone)]
struct Dragged {
    id: String,
    name: SharedString,
}

impl Render for Dragged {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens();
        div()
            .px(u(12.0))
            .h(u(28.0))
            .flex()
            .items_center()
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(tokens.outline)
            .bg(tokens.panel)
            .text_size(u(text::BODY))
            .text_color(tokens.text)
            .child(self.name.clone())
    }
}

impl ProviderList {
    pub fn new(_: &mut Context<Self>) -> Self {
        Self {
            current: None,
            rows: HashMap::new(),
            form: None,
            before: None,
            error: None,
        }
    }

    /// Gives the keyboard to the list.
    pub fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // There always is a row, as the built-in providers cannot be removed.
        if let Some(id) = self.current_of(&settings(cx).listed()) {
            self.select(&id, window, cx);
        }
    }

    /// The provider that the keys are for: the selected one, or the first one if there is none.
    fn current_of(&self, listed: &[Listed]) -> Option<String> {
        let is_current = |listed: &&Listed| Some(&listed.provider.id) == self.current.as_ref();
        let found = listed.iter().find(is_current).or(listed.first());
        found.map(|listed| listed.provider.id.clone())
    }

    fn handle(&mut self, id: &str, cx: &mut Context<Self>) -> FocusHandle {
        let new = || cx.focus_handle().tab_index(0);
        self.rows.entry(id.to_owned()).or_insert_with(new).clone()
    }

    fn select(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.current = Some(id.to_owned());
        self.handle(id, cx).focus(window, cx);
        cx.notify();
    }

    fn step(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        let listed = settings(cx).listed();
        let current = self.current_of(&listed);
        let place = listed
            .iter()
            .position(|it| Some(&it.provider.id) == current.as_ref());
        let next = match (place, down) {
            (Some(place), true) => place + 1,
            (Some(place), false) => place.wrapping_sub(1),
            (None, _) => 0,
        };
        // The one with the form has no row to go to.
        let form = self.form.as_ref().and_then(|(id, _)| id.clone());
        if let Some(next) = listed
            .get(next)
            .filter(|it| Some(&it.provider.id) != form.as_ref())
        {
            self.select(&next.provider.id, window, cx);
        }
    }

    /// Changes the providers. What came before can no longer be taken back.
    fn change<T>(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut SongSettings) -> T,
    ) -> Option<T> {
        let store = Services::global(cx).settings.clone();
        self.before = None;
        self.error = None;
        cx.notify();
        match songs::change(&store, change) {
            Ok(result) => Some(result),
            Err(error) => {
                self.error = Some(sentence(&error.to_string()).into());
                None
            }
        }
    }

    fn switch(&mut self, id: &str, on: bool, cx: &mut Context<Self>) {
        self.change(cx, |songs| songs.switch(id, on));
    }

    fn toggle(&mut self, id: &str, cx: &mut Context<Self>) {
        self.change(cx, |songs| {
            let mut listed = songs.listed().into_iter();
            if let Some(listed) = listed.find(|listed| listed.provider.id == id) {
                songs.switch(id, !listed.is_on);
            }
        });
    }

    /// Moves a provider by one place, if there is one.
    fn shift(&mut self, id: &str, down: bool, cx: &mut Context<Self>) {
        let listed = settings(cx).listed();
        let Some(place) = listed.iter().position(|listed| listed.provider.id == id) else {
            return;
        };
        let to = match down {
            true => place + 1,
            false => place.wrapping_sub(1),
        };
        if to < listed.len() {
            self.change(cx, |songs| songs.move_to(id, to));
        }
    }

    fn duplicate(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Some(copy)) = self.change(cx, |songs| songs.duplicate(id)) {
            self.select(&copy, window, cx);
        }
    }

    fn remove(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let listed = settings(cx).listed();
        let Some(place) =
            (listed.iter()).position(|it| it.provider.id == id && it.origin == Origin::Own)
        else {
            return;
        };
        let Some(Some(removed)) = self.change(cx, |songs| songs.remove(id)) else {
            return;
        };
        self.before = Some(Before {
            what: format!("Removed \u{201c}{}\u{201d}.", listed[place].provider.name),
            change: Change::Removed(removed),
        });
        self.rows.remove(id);
        // The one that takes its place is next.
        let next = listed.get(place + 1).or(listed.get(place.wrapping_sub(1)));
        if let Some(next) = next {
            self.select(&next.provider.id, window, cx);
        }
    }

    fn reset(&mut self, id: &str, cx: &mut Context<Self>) {
        let mut listed = settings(cx).listed().into_iter();
        let Some(changed) = listed.find(|it| it.provider.id == id && it.origin == Origin::Changed)
        else {
            return;
        };
        if self.change(cx, |songs| songs.reset(id)).is_some() {
            self.before = Some(Before {
                what: format!("\u{201c}{}\u{201d} was reset.", changed.provider.name),
                change: Change::Reset(changed.provider),
            });
        }
    }

    fn reset_all(&mut self, cx: &mut Context<Self>) {
        let before = Box::new(settings(cx));
        if self.change(cx, SongSettings::reset_built_in).is_some() {
            self.before = Some(Before {
                what: "The built-in providers were reset.".to_owned(),
                change: Change::ResetAll(before),
            });
        }
    }

    fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Before { what, change }) = self.before.take() else {
            return;
        };
        match change {
            Change::Removed(removed) => {
                if let Some(id) = self.change(cx, |songs| songs.restore(removed)) {
                    self.select(&id, window, cx);
                }
            }
            Change::Reset(provider) => {
                let again = provider.clone();
                if let Some(Err(error)) = self.change(cx, |songs| songs.put(provider)) {
                    self.error = Some(sentence(&error.to_string()).into());
                    let change = Change::Reset(again);
                    self.before = Some(Before { what, change });
                }
            }
            Change::ResetAll(before) => {
                self.change(cx, |songs| {
                    songs.providers = before.providers;
                    songs.provider_order = before.provider_order;
                    songs.switched = before.switched;
                });
            }
        }
    }

    /// Opens the form for a provider, or for a new one.
    fn edit(&mut self, id: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        let mut listed = settings(cx).listed().into_iter();
        let provider = match id {
            Some(id) => match listed.find(|listed| listed.provider.id == id) {
                Some(listed) => listed.provider,
                None => return,
            },
            None => MusicProvider::default(),
        };
        (self.before, self.error) = (None, None);
        if let Some(id) = id {
            self.current = Some(id.to_owned());
        }
        let form = cx.new(|cx| ProviderForm::new(provider, window, cx));
        cx.subscribe_in(&form, window, |this, _, event, window, cx| {
            this.form = None;
            match event {
                FormEvent::Saved(id) => this.select(id, window, cx),
                FormEvent::Cancelled => this.focus(window, cx),
            }
        })
        .detach();
        self.form = Some((id.map(str::to_owned), form));
        cx.notify();
    }

    /// What can be done with the whole list, for the menu of the setting.
    pub fn menu(this: &Entity<Self>, menu: PopupMenu, cx: &App) -> PopupMenu {
        if !settings(cx).is_built_in_changed() {
            return menu;
        }
        let reset = PopupMenuItem::new(RESET_ALL);
        menu.item(does(this, reset, |list, _, cx| list.reset_all(cx)))
    }

    /// What can be done with a provider: for the right click, the keys and the button.
    fn entry_menu(this: &Entity<Self>, id: &str, menu: PopupMenu, cx: &App) -> PopupMenu {
        let songs = settings(cx);
        let all = songs.listed();
        let Some(place) = all.iter().position(|listed| listed.provider.id == id) else {
            return menu;
        };
        let listed = &all[place];
        // The keys are for the current one.
        let is_current = this.read(cx).current_of(&all).as_deref() == Some(id);
        let key = |key: &BuiltinKey| key.shown(cx).filter(|_| is_current);
        let act = |item, act: fn(&mut Self, &str, &mut Window, &mut Context<Self>)| {
            let id = id.to_owned();
            does(this, item, move |list, window, cx| {
                act(list, &id, window, cx)
            })
        };
        let is_default = listed.is_usable() && songs.default_provider == id;
        let switch = match listed.is_on {
            true => "Turn Off",
            false => "Turn On",
        };
        menu.when(!is_default && listed.problem.is_none(), |menu| {
            let item = PopupMenuItem::new("Make Default");
            menu.item(act(item, |list, id, _, cx| {
                list.change(cx, |songs| songs.make_default(id));
            }))
        })
        .item(act(
            keyed_item("Edit", key(&builtin_keys::EDIT_PROVIDER)),
            |list, id, window, cx| list.edit(Some(id), window, cx),
        ))
        .item(act(
            keyed_item("Duplicate", key(&builtin_keys::DUPLICATE_PROVIDER)),
            Self::duplicate,
        ))
        .item(act(
            keyed_item(switch, key(&builtin_keys::TOGGLE_PROVIDER)),
            |list, id, _, cx| list.toggle(id, cx),
        ))
        .when(place > 0, |menu| {
            let item = keyed_item("Move Up", key(&builtin_keys::MOVE_PROVIDER_UP));
            menu.item(act(item, |list, id, _, cx| list.shift(id, false, cx)))
        })
        .when(place + 1 < all.len(), |menu| {
            let item = keyed_item("Move Down", key(&builtin_keys::MOVE_PROVIDER_DOWN));
            menu.item(act(item, |list, id, _, cx| list.shift(id, true, cx)))
        })
        .when(listed.origin == Origin::Changed, |menu| {
            let item = PopupMenuItem::new("Reset to Original");
            menu.item(act(item, |list, id, _, cx| list.reset(id, cx)))
        })
        .when(listed.origin == Origin::Own, |menu| {
            let item = keyed_danger("Remove", key(&builtin_keys::REMOVE_PROVIDER));
            menu.item(act(item, Self::remove))
        })
    }

    fn row(
        &mut self,
        place: (usize, usize),
        listed: &Listed,
        is_default: bool,
        is_current: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let id = listed.provider.id.clone();
        let handle = self.handle(&id, cx).tab_stop(is_current);
        // Its menu takes the keyboard, and it still is the one that is meant.
        let is_selected = self.current.as_ref() == Some(&id) || handle.is_focused(window);
        let tokens = cx.tokens().clone();
        let name = SharedString::from(match listed.provider.name.trim() {
            "" => id.clone(),
            name => name.to_owned(),
        });
        let address = listed.provider.url.trim();
        let address = address.strip_prefix("https://").unwrap_or(address);
        let address = SharedString::from(address.to_owned());
        let problem = (listed.problem.as_ref()).map(|problem| sentence(&problem.to_string()));
        let mut label = vec![name.to_string()];
        label.extend(is_default.then(|| "default".to_owned()));
        label.extend((!listed.is_on).then(|| "off".to_owned()));
        label.push(address.to_string());
        let label = match &problem {
            Some(problem) => format!("{}. {problem}", label.join(", ")),
            None => label.join(", "),
        };
        let quiet = match is_selected {
            true => tokens.text_secondary,
            false => tokens.text_tertiary,
        };
        let shown = match listed.is_on {
            true => tokens.text,
            false => quiet,
        };
        let badge = is_default.then(|| {
            div()
                .flex_none()
                .text_size(u(text::SMALL))
                .text_color(tokens.accent_text)
                .child("Default")
        });
        // One line high: an address without room wraps to the second, out of sight.
        let line = div()
            .w_full()
            .min_w_0()
            .h(u(LINE))
            .overflow_hidden()
            .flex()
            .flex_wrap()
            .content_start()
            .gap_x(u(12.0))
            .child(
                div()
                    .max_w_full()
                    .truncate()
                    .text_color(shown)
                    .child(name.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(u(MIN_ADDRESS))
                    .truncate()
                    .text_color(quiet)
                    .child(address),
            );
        let more = {
            let (this, id) = (cx.weak_entity(), id.clone());
            Button::new(SharedString::from(format!("more-{id}")))
                .ghost()
                .xsmall()
                .tab_stop(false)
                .icon(icon("ellipsis", 14.0, tokens.text_secondary))
                .tooltip("More")
                .accessibility_label(format!("More for {name}"))
                .dropdown_menu(move |menu, _, cx| match this.upgrade() {
                    Some(this) => Self::entry_menu(&this, &id, menu, cx),
                    None => menu,
                })
        };
        let switched = id.clone();
        let switch = Switch::new(SharedString::from(format!("switch-{id}")))
            .small()
            .tab_stop(false)
            .checked(listed.is_on)
            .accessibility_label(format!("Use {name}"))
            .on_click(cx.listener(move |this, on: &bool, window, cx| {
                this.switch(&switched, *on, cx);
                this.select(&switched, window, cx);
            }));
        let pressed = id.clone();
        let controls = div()
            .id("controls")
            .flex_none()
            .flex()
            .items_center()
            .gap(u(8.0))
            // The menu of the button names the keys of the current row.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.current = Some(pressed.clone());
                    cx.notify();
                }),
            )
            // A click on them is not one on the row.
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(more)
            .child(switch);
        let dragged = Dragged {
            id: id.clone(),
            name: name.clone(),
        };
        let (own, index, over) = (id.clone(), place.0, tokens.accent);
        let clicked = id.clone();
        let of = |act: fn(&mut Self, &str, &mut Window, &mut Context<Self>)| {
            let id = id.clone();
            move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                act(this, &id, window, cx);
            }
        };
        let edit = of(|this, id, window, cx| this.edit(Some(id), window, cx));
        let toggle = of(|this, id, _, cx| this.toggle(id, cx));
        let duplicate = of(Self::duplicate);
        let up = of(|this, id, _, cx| this.shift(id, false, cx));
        let down = of(|this, id, _, cx| this.shift(id, true, cx));
        let remove = of(Self::remove);
        let row = row_frame(
            div().id(SharedString::from(format!("provider-{id}"))),
            is_selected,
            &tokens,
        )
        .role(Role::ListBoxOption)
        .aria_label(label)
        .aria_selected(is_selected)
        .aria_position_in_set(place.0 + 1)
        .aria_size_of_set(place.1)
        .test_support()
        .key_context(CONTEXT)
        .track_focus(&handle)
        .on_action(cx.listener(|this, _: &PreviousProvider, window, cx| {
            this.step(false, window, cx);
        }))
        .on_action(cx.listener(|this, _: &NextProvider, window, cx| this.step(true, window, cx)))
        .on_action(cx.listener(move |this, _: &EditProvider, window, cx| edit(this, window, cx)))
        .on_action(cx.listener(move |this, _: &ToggleProvider, window, cx| {
            toggle(this, window, cx);
        }))
        .on_action(cx.listener(move |this, _: &DuplicateProvider, window, cx| {
            duplicate(this, window, cx);
        }))
        .on_action(cx.listener(move |this, _: &MoveUp, window, cx| up(this, window, cx)))
        .on_action(cx.listener(move |this, _: &MoveDown, window, cx| down(this, window, cx)))
        .on_action(cx.listener(move |this, _: &RemoveProvider, window, cx| {
            remove(this, window, cx);
        }))
        .on_action(cx.listener(|this, _: &Undo, window, cx| this.undo(window, cx)))
        .min_h(u(36.0))
        .py(u(if problem.is_some() { 6.0 } else { 0.0 }))
        .flex()
        .items_center()
        .gap(u(8.0))
        .pl(u(ROW_INSET - 4.0))
        .pr(u(8.0))
        .line_height(u(LINE))
        .on_drag(dragged, |dragged, _, _, cx| cx.new(|_| dragged.clone()))
        .can_drop(move |dragged, _, _| {
            (dragged.downcast_ref::<Dragged>()).is_some_and(|dragged| dragged.id != own)
        })
        .drag_over::<Dragged>(move |style, _, _, _| style.border_color(over))
        .on_drop(cx.listener(move |this, dragged: &Dragged, window, cx| {
            this.change(cx, |songs| songs.move_to(&dragged.id, index));
            this.select(&dragged.id, window, cx);
        }))
        .on_click(cx.listener(move |this, _, window, cx| this.select(&clicked, window, cx)))
        .child(icon("grip-vertical", 14.0, tokens.text_tertiary))
        .child(
            div()
                .flex_none()
                .when(!listed.is_on, |this| this.opacity(DISABLED))
                .child(provider_icon(&listed.provider, tokens.text_secondary, cx)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(line)
                .children(problem.map(|problem| {
                    div()
                        .text_size(u(text::SMALL))
                        .line_height(u(16.0))
                        .text_color(tokens.warning)
                        .child(problem)
                })),
        )
        .children(badge)
        .child(controls)
        .reveal_on_tab();
        let (right_clicked, of_menu) = (id.clone(), id.clone());
        div()
            .id(SharedString::from(format!("provider-row-{id}")))
            .test_support()
            .child(row)
            .entry_menu_of(
                cx.weak_entity(),
                None,
                move |this, window, cx| this.select(&right_clicked, window, cx),
                move |list, menu, _, cx| Self::entry_menu(list, &of_menu, menu, cx),
            )
    }
}

impl Render for ProviderList {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let songs = settings(cx);
        let listed = songs.listed();
        let current = self.current_of(&listed);
        let default = songs.opens_in().map(|provider| provider.id);
        // The provider with the form may have been removed elsewhere.
        let is_there = |id: &Option<String>| {
            id.as_ref()
                .is_none_or(|id| listed.iter().any(|listed| listed.provider.id == *id))
        };
        self.form.take_if(|(id, _)| !is_there(id));
        let form = self.form.clone();
        let mut rows = Vec::new();
        for (index, provider) in listed.iter().enumerate() {
            let id = &provider.provider.id;
            rows.push(match &form {
                Some((Some(of), form)) if of == id => form.clone().into_any_element(),
                _ => {
                    let is_default = default.as_ref() == Some(id);
                    let is_current = current.as_ref() == Some(id);
                    let place = (index, listed.len());
                    self.row(place, provider, is_default, is_current, window, cx)
                        .into_any_element()
                }
            });
        }
        let is_adding = matches!(form, Some((None, _)));
        let new = form.and_then(|(of, form)| of.is_none().then_some(form));
        let tokens = cx.tokens();
        let before = self.before.as_ref().map(|before| {
            div()
                .id("providers-changed")
                .role(Role::Status)
                .aria_label(before.what.clone())
                .test_support()
                .flex()
                .items_center()
                .gap(u(8.0))
                .text_color(tokens.text_secondary)
                .child(before.what.clone())
                .child(
                    Button::new("undo-providers")
                        .ghost()
                        .small()
                        .named("Undo")
                        .tooltip_with_keys("Bring it back", &Undo, CONTEXT, cx)
                        .on_click(cx.listener(|this, _, window, cx| this.undo(window, cx))),
                )
        });
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(u(4.0))
            .child(
                div()
                    .id("provider-list")
                    .role(Role::ListBox)
                    .aria_label("Music providers")
                    .test_support()
                    .children(rows),
            )
            .children(new)
            .when_some(self.error.clone(), |this, error| {
                this.child(
                    div()
                        .id("providers-error")
                        .role(Role::Alert)
                        .aria_label(error.clone())
                        .test_support()
                        .text_color(tokens.danger)
                        .child(error),
                )
            })
            .children(before)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(u(8.0))
                    .when(!is_adding, |this| {
                        this.child(
                            Button::new("add-provider")
                                .outline()
                                .small()
                                .icon(icon("plus", 14.0, tokens.text_secondary))
                                .named("Add Provider")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.edit(None, window, cx);
                                })),
                        )
                    })
                    .when(songs.is_built_in_changed(), |this| {
                        this.child(
                            Button::new("reset-providers")
                                .ghost()
                                .small()
                                .named(RESET_ALL)
                                .on_click(cx.listener(|this, _, _, cx| this.reset_all(cx))),
                        )
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn every_icon_can_be_drawn() {
        let built_in = deck_songs::providers::built_in();
        let own = built_in.iter().map(MusicProvider::icon_name);
        for name in ICONS.iter().map(|(name, _)| *name).chain(own) {
            assert_eq!(drawn(name), Some(RowIcon::Named(name.to_owned().into())));
            assert!(ICONS.iter().any(|(known, _)| *known == name), "{name}");
        }
        assert_eq!(drawn("\u{1f3b5}"), Some(RowIcon::Emoji("\u{1f3b5}".into())));
        for wrong in ["", "no-such-icon"] {
            assert_eq!(drawn(wrong), None, "{wrong:?}");
        }
    }

    #[test]
    fn built_in_providers_have_their_marks_and_others_an_icon() {
        let without = |provider: &MusicProvider| mark_of(provider).is_none();
        let without: Vec<_> = (deck_songs::providers::built_in().into_iter())
            .filter(without)
            .map(|provider| provider.id)
            .collect();
        // Those that Simple Icons does not have.
        assert_eq!(without, ["amazon-music", "yandex-music"]);
        let own = MusicProvider::new("own-spotify", "Spotify", "https://open.spotify.com/{query}");
        assert_eq!(mark_of(&own), None);
        // Shazam has a mark, but no provider can have that.
        let shazam = MusicProvider::new("shazam", "Shazam", "https://example.com/{query}");
        assert_eq!(mark_of(&shazam), None);
    }

    #[test]
    fn the_setting_says_where_songs_open_instead() {
        let mut settings = SongSettings::default();
        assert_eq!(stand_in(&settings), None);
        settings.switch("spotify", false);
        assert_eq!(
            stand_in(&settings).unwrap(),
            "Spotify is off, so songs open in SoundCloud."
        );
        settings.default_provider = "gone".into();
        assert_eq!(
            stand_in(&settings).unwrap(),
            "The one that was chosen is gone, so songs open in SoundCloud."
        );
        settings.providers = vec![MusicProvider::new("gone", "Mine", "x")];
        assert_eq!(
            stand_in(&settings).unwrap(),
            "Mine cannot be used as it is, so songs open in SoundCloud."
        );
        for provider in deck_songs::providers::built_in() {
            settings.switch(&provider.id, false);
        }
        assert!(
            stand_in(&settings)
                .unwrap()
                .starts_with("All music providers are off.")
        );
    }
}
