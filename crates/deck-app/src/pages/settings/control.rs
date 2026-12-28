//! The control for one setting.

use super::appearance;
use super::currencies::CurrencyList;
use super::default_app::DefaultApp;
use super::entries::{EntryKind, EntryList};
use super::layout;
use super::linked::{self, DeviceSetting, Owner};
use super::music_providers::{self, ProviderList};
use super::rates::RateSources;
use super::song_service::{SongCredits, SongService};
use super::typing::{self, TypingSetup};
use crate::commands::TOGGLE_PALETTE;
use crate::services::songs::{self, ACCEPTED, PROVIDERS, SOURCE};
use crate::services::{
    BindError, BindingId, CURRENCIES, DOWNLOAD_RATES, FIX, OnConflict, Services,
};
use crate::songs::{SourceButton, SourceChosen};
use crate::system::associations;
use crate::theme::{self, ActiveTokens as _, text, u};
use crate::ui::list_field::place_of;
use crate::ui::{
    DISABLED, EntryMenu as _, FieldMenu as _, ListChanged, ListField, ListKind, Named as _,
    Segmented, ShortcutField, ShortcutFieldEvent, does, icon, number, percent,
};
use deck_core::accent::Accent;
use deck_core::settings::{Appearance, SettingDescriptor, SettingKind};
use deck_core::shortcut::Shortcut;
use deck_core::toml::Value;
use gpui_kit::base::{ElementExt as _, TestSupportExt as _};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::color_picker::{ColorPickerEvent, ColorPickerState};
use gpui_kit::component::input::{Input, InputEvent, InputState, NumberInput};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::searchable_list::SearchableListItem;
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{IndexPath, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::rc::Rc;
use std::time::Duration;

/// How long typing must pause before a text takes effect. Enter and leaving the field do it at
/// once.
const TYPING_PAUSE: Duration = Duration::from_millis(600);
/// A slider with more steps than this cannot be set precisely, so a number field is shown.
const MAX_SLIDER_STEPS: f64 = 400.0;
/// More options than this do not fit next to each other.
const MAX_SEGMENTS: usize = 4;
/// Nor do options with more letters than this together.
const MAX_LETTERS: usize = 48;
/// The width of text fields and sliders, in design pixels.
const WIDTH: f32 = 240.0;
const RESET: &str = "Reset to default";
const GLASS: &str = "appearance.glass";
const WINDOW_OPACITY: &str = "appearance.window_opacity";
/// The shortcut of a command, which is kept here for being a setting of the palette. The shortcuts service
/// changes it, as more goes with the keys than this setting.
const PALETTE_SHORTCUT: &str = "palette.toggle_shortcut";

/// Where the values of settings are. [`Services`] has those of the application; a feature that
/// keeps settings elsewhere, such as an extension, gives its own to
/// [`SettingControl::with_values`].
pub trait SettingValues {
    /// The value of the setting with this id.
    fn get(&self, id: &str) -> Option<Value>;
    /// Changes it, or says why that is not possible.
    fn set(&self, id: &str, value: Value) -> Result<(), String>;
    /// Gives it its default again.
    fn reset(&self, id: &str) -> Result<(), String>;
    /// Whether it has its default; `None` when the default is not known.
    fn is_default(&self, id: &str) -> Option<bool>;
}

impl SettingValues for Services {
    fn get(&self, id: &str) -> Option<Value> {
        self.settings.get_value(id)
    }

    fn set(&self, id: &str, value: Value) -> Result<(), String> {
        use deck_core::settings::SettingsError;
        if id == PALETTE_SHORTCUT
            && let Some(shortcut) = value.as_str().and_then(as_choice)
        {
            let bound = (self.shortcuts).bind(&TOGGLE_PALETTE.into(), shortcut, OnConflict::Refuse);
            return bound.map_err(not_bound);
        }
        self.settings
            .set_value(id, value)
            .map_err(|error| match error {
                // The row already says which setting it is.
                SettingsError::InvalidValue { reason, .. } => reason,
                other => other.to_string(),
            })
    }

    fn reset(&self, id: &str) -> Result<(), String> {
        if id == PALETTE_SHORTCUT {
            let reset = (self.shortcuts).reset(&TOGGLE_PALETTE.into(), OnConflict::Refuse);
            return reset.map_err(not_bound);
        }
        let reset = self.settings.reset_value(id);
        reset.map_err(|error| error.to_string())
    }

    fn is_default(&self, id: &str) -> Option<bool> {
        Services::is_default(self, id)
    }
}

/// The shortcut that a text says, or none if it is empty. `None` if it cannot be read.
fn as_choice(text: &str) -> Option<Option<Shortcut>> {
    match text {
        "" => Some(None),
        text => text.parse().ok().map(Some),
    }
}

fn not_bound(error: BindError) -> String {
    format!("Not changed: {error}.")
}

/// Edits one setting, whatever its kind.
///
/// Changes go to the store at once. The control reads the store each time it is drawn, so it also
/// follows changes made elsewhere; whoever owns it redraws it when the store changes.
pub struct SettingControl {
    setting: SettingDescriptor,
    values: Rc<dyn SettingValues>,
    kind: Kind,
    focus: FocusHandle,
    /// What the widget was made to show last: a value of the store, and whether for the dark theme,
    /// in which an accent has another color. The widgets that keep their own state are updated when
    /// this is not what they should show, or when it is `None`.
    shown: Option<Shown>,
    /// Something typed that the store does not have, because it is not finished or not valid.
    draft: bool,
    error: Option<SharedString>,
    /// Puts the draft into the store after a pause.
    typing: Option<Task<()>>,
    /// The keyboard layouts there are, for the settings about them.
    layouts: Option<SharedString>,
    /// Whether the switch works, for the one that needs a setup.
    setup: Option<Entity<TypingSetup>>,
    /// Where the exchange rates come from, for the switch that allows them.
    rates: Option<Entity<RateSources>>,
    /// Who is credited for the recognition of songs, for the setting that allows it.
    credits: Option<Entity<SongCredits>>,
}

/// See [`SettingControl::shown`].
#[derive(Clone, PartialEq)]
struct Shown {
    value: Option<Value>,
    dark: bool,
}

enum Kind {
    Toggle,
    Text(Entity<InputState>),
    Path(Entity<InputState>),
    Slider(Entity<SliderState>),
    Number(Entity<InputState>),
    Segments,
    Select(Entity<SelectState<Vec<Choice>>>),
    Shortcut(Entity<ShortcutField>),
    /// The shortcut of a command, which is no value of the store.
    Command(Entity<ShortcutField>),
    Color(Entity<ColorPickerState>),
    List(Entity<InputState>),
    /// Applications, one by one or in a few words.
    Apps {
        list: Entity<ListField>,
        is_open: bool,
    },
    /// Currencies in their order.
    Currencies(Entity<CurrencyList>),
    /// Music providers in their order.
    Providers(Entity<ProviderList>),
    /// Whether songs may be recognized.
    SongService(Entity<SongService>),
    /// What songs are recognized from.
    SongSource(Entity<SourceButton>),
    /// Which program opens files, which the system keeps.
    DefaultApp(Entity<DefaultApp>),
    /// The entries of a table, below the text of the setting.
    Entries(Entity<EntryList>),
    /// Another page has the editor.
    Linked(Owner),
    Device(DeviceSetting),
    /// Entries that nobody has an editor for.
    Unknown,
    Theme,
    Accent(Entity<ColorPickerState>),
}

/// An option of a drop-down, by its index in the descriptor.
#[derive(Clone)]
struct Choice {
    index: usize,
    label: SharedString,
}

impl SearchableListItem for Choice {
    type Value = usize;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &usize {
        &self.index
    }
}

impl SettingControl {
    /// The control for this setting of the application.
    pub fn new(setting: SettingDescriptor, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let values = Rc::new(Services::global(cx).clone());
        Self::with_values(setting, values, window, cx)
    }

    /// The control for a setting whose value is somewhere else.
    pub fn with_values(
        setting: SettingDescriptor,
        values: Rc<dyn SettingValues>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let value = values.get(&setting.id);
        let kind = Self::build(&setting, value.as_ref(), window, cx);
        // Closing the window right after typing must not lose the text.
        cx.on_release(|this, cx| this.commit_draft(cx)).detach();
        let focus = cx.focus_handle();
        let dark = cx.tokens().dark;
        if layout::names_layouts(&setting.id) {
            let services = Services::global(cx).clone();
            let known = cx.background_spawn(async move { layout::layouts(&services) });
            cx.spawn(async move |this, cx| {
                let known = known.await;
                // Fails when the control is gone.
                let _ = this.update(cx, |this: &mut Self, cx| {
                    this.layouts = known;
                    cx.notify();
                });
            })
            .detach();
        }
        let setup = (setting.id == typing::SWITCH).then(|| {
            let setup = cx.new(TypingSetup::new);
            cx.observe(&setup, |_, _, cx| cx.notify()).detach();
            setup
        });
        let rates = (setting.id == DOWNLOAD_RATES).then(|| cx.new(RateSources::new));
        let credits = (setting.id == ACCEPTED).then(|| cx.new(|_| SongCredits::new()));
        Self {
            setting,
            values,
            kind,
            focus,
            shown: Some(Shown { value, dark }),
            draft: false,
            error: None,
            typing: None,
            layouts: None,
            setup,
            rates,
            credits,
        }
    }

    fn build(
        setting: &SettingDescriptor,
        value: Option<&Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Kind {
        match setting.id.as_str() {
            "appearance.theme" => return Kind::Theme,
            "appearance.accent" => return Kind::Accent(Self::color_picker(value, window, cx)),
            layout::SHORTCUT => {
                let title = setting.title.clone();
                let field = ShortcutField::for_command(title, FIX.into(), window, cx);
                return Kind::Command(field);
            }
            CURRENCIES => return Kind::Currencies(cx.new(CurrencyList::new)),
            PROVIDERS => return Kind::Providers(cx.new(ProviderList::new)),
            ACCEPTED => return Kind::SongService(cx.new(|_| SongService)),
            SOURCE => {
                let chosen = value.and_then(Value::as_str).unwrap_or_default().to_owned();
                let button = cx.new(|cx| SourceButton::new(chosen, cx));
                cx.subscribe(&button, |this, _, SourceChosen(id), cx| {
                    let store = Services::global(cx).settings.clone();
                    let id = id.clone();
                    // Not through the values, which take only what they were told of.
                    let changed = songs::change(&store, |songs| songs.source = id);
                    this.error = changed.err().map(|error| error.to_string().into());
                    cx.notify();
                })
                .detach();
                return Kind::SongSource(button);
            }
            associations::SETTING => {
                let app = cx.new(|cx| DefaultApp::new(window, cx));
                cx.observe(&app, |this, app, cx| {
                    this.error = app.read(cx).error();
                    cx.notify();
                })
                .detach();
                return Kind::DefaultApp(app);
            }
            layout::APPS => {
                let (title, apps) = (setting.title.clone(), texts(value));
                let list =
                    cx.new(|cx| ListField::new(ListKind::Apps, title, "None", apps, window, cx));
                cx.subscribe(&list, |this, _, ListChanged(apps), cx| {
                    this.commit(apps.clone(), cx);
                })
                .detach();
                return Kind::Apps {
                    list,
                    is_open: false,
                };
            }
            id => {
                if let Some(owner) = Owner::of(id) {
                    return Kind::Linked(owner);
                }
                if let Some(device) = DeviceSetting::of(id) {
                    return Kind::Device(device);
                }
            }
        }
        match &setting.kind {
            SettingKind::Entries => match EntryKind::of(&setting.id) {
                Some(kind) => Kind::Entries(cx.new(|cx| EntryList::new(kind, cx))),
                None => Kind::Unknown,
            },
            SettingKind::Toggle => Kind::Toggle,
            SettingKind::Text => Kind::Text(Self::text_field(value, false, "", window, cx)),
            SettingKind::Secret => Kind::Text(Self::text_field(value, true, "Not set", window, cx)),
            SettingKind::Path { directory } => {
                let placeholder = if *directory {
                    "Choose a folder"
                } else {
                    "Choose a file"
                };
                Kind::Path(Self::text_field(value, false, placeholder, window, cx))
            }
            SettingKind::Number { min, max, step, .. } => {
                // The rest of the range would do nothing.
                let least = f64::from(theme::MIN_GLASS_OPACITY);
                let min = if setting.id == WINDOW_OPACITY {
                    &least
                } else {
                    min
                };
                let current = value.and_then(as_number).unwrap_or(*min);
                if (max - min) / step <= MAX_SLIDER_STEPS {
                    let slider = cx.new(|_| {
                        SliderState::new()
                            .min(*min as f32)
                            .max(*max as f32)
                            .step(*step as f32)
                            .default_value(current as f32)
                    });
                    cx.subscribe(&slider, |this, _, event, cx| match event {
                        // Resizing the slider under the pointer would make it run away.
                        SliderEvent::Change(_) if this.setting.id == "appearance.ui_scale" => {
                            cx.notify();
                        }
                        SliderEvent::Change(value) | SliderEvent::Release(value) => {
                            this.commit_number(f64::from(value.start()), cx);
                        }
                    })
                    .detach();
                    Kind::Slider(slider)
                } else {
                    let (min, max, step) = (*min, *max, *step);
                    let field = cx.new(|cx| {
                        InputState::new(window, cx)
                            .default_value(number(current))
                            .min(min)
                            .max(max)
                            .step(step)
                    });
                    Self::watch(&field, window, cx);
                    Kind::Number(field)
                }
            }
            SettingKind::Choice { options } if fits_in_a_row(options) => Kind::Segments,
            SettingKind::Choice { options } => {
                let selected = option_index(options, value);
                let items = options
                    .iter()
                    .enumerate()
                    .map(|(index, (_, label))| Choice {
                        index,
                        label: label.clone().into(),
                    })
                    .collect::<Vec<_>>();
                let select =
                    cx.new(|cx| SelectState::new(items, selected.map(IndexPath::new), window, cx));
                cx.subscribe(&select, |this, _, event, cx| {
                    if let SelectEvent::Confirm(Some(index)) = event {
                        this.choose(*index, cx);
                    }
                })
                .detach();
                Kind::Select(select)
            }
            SettingKind::Shortcut => {
                Kind::Shortcut(Self::shortcut_field(setting, value, window, cx))
            }
            SettingKind::Color => Kind::Color(Self::color_picker(value, window, cx)),
            SettingKind::List => {
                let field = cx.new(|cx| {
                    let placeholder = layout::placeholder(&setting.id).unwrap_or("Add an entry");
                    InputState::new(window, cx).placeholder(placeholder)
                });
                cx.subscribe_in(&field, window, |this, _, event, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        this.add_item(window, cx);
                    }
                })
                .detach();
                Kind::List(field)
            }
        }
    }

    fn shortcut_field(
        setting: &SettingDescriptor,
        value: Option<&Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ShortcutField> {
        let title = setting.title.clone();
        let shortcut = as_shortcut(value);
        let field = cx.new(|cx| {
            let field = ShortcutField::new(title, shortcut, window, cx).without_error();
            // The only setting of this kind.
            field.belonging_to(BindingId::Command(TOGGLE_PALETTE.into()))
        });
        cx.subscribe(&field, |this, field, event, cx| {
            let ShortcutFieldEvent::Changed(shortcut) = event else {
                return;
            };
            let text = shortcut.map(|shortcut| shortcut.to_string());
            this.commit(text.unwrap_or_default(), cx);
            if let Some(error) = this.error.clone() {
                let stored = as_shortcut(this.value(cx).as_ref());
                field.update(cx, |field, cx| {
                    field.set_value(stored, cx);
                    field.set_error(Some(error), cx);
                });
            }
        })
        .detach();
        // The row of the setting has the place for it.
        cx.observe(&field, |this, field, cx| {
            this.error = field.read(cx).error();
            cx.notify();
        })
        .detach();
        field
    }

    fn text_field(
        value: Option<&Value>,
        secret: bool,
        placeholder: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let text = value.and_then(Value::as_str).unwrap_or_default().to_owned();
        let field = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .default_value(text)
                .masked(secret)
        });
        Self::watch(&field, window, cx);
        field
    }

    /// Puts what is typed into the store: at once on Enter and when the field loses the focus,
    /// else after a pause.
    fn watch(field: &Entity<InputState>, window: &mut Window, cx: &mut Context<Self>) {
        cx.subscribe_in(field, window, |this, field, event, _, cx| match event {
            InputEvent::Change => {
                let typed = field.read(cx).value();
                if this.value(cx).as_ref().map(as_text).as_deref() == Some(&*typed) {
                    // Nothing was typed, or it was taken back.
                    this.typing = None;
                    this.draft = false;
                    if this.error.take().is_some() {
                        cx.notify();
                    }
                    return;
                }
                this.draft = true;
                this.typing = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(TYPING_PAUSE).await;
                    // Fails when the control is gone, which commits by itself.
                    let _ = this.update(cx, |this, cx| {
                        this.commit_draft(cx);
                        if !this.draft {
                            // Whoever is still typing does not want "7." to become "7".
                            this.shown = Some(this.wanted(cx));
                        }
                        cx.notify();
                    });
                }));
            }
            InputEvent::PressEnter { .. } | InputEvent::Blur => {
                this.commit_draft(cx);
                if !this.draft {
                    this.note_shown(cx);
                }
                cx.notify();
            }
            InputEvent::Focus => {}
        })
        .detach();
    }

    fn color_picker(
        value: Option<&Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ColorPickerState> {
        let color = as_accent(value).map(|accent| theme::color(accent.color(cx.tokens().dark)));
        let picker = cx.new(|cx| {
            let state = ColorPickerState::new(window, cx);
            match color {
                Some(color) => state.default_value(color),
                None => state,
            }
        });
        cx.subscribe(&picker, |this, _, event, cx| {
            if let ColorPickerEvent::Change(Some(color)) = event {
                let picked = theme::to_rgb(*color);
                let current = as_accent(this.value(cx).as_ref());
                // The picker also reports the color it was given.
                if current.map(|accent| accent.color(cx.tokens().dark)) != Some(picked) {
                    let preset = Accent::presets().iter().find(|preset| {
                        matches!(this.kind, Kind::Accent(_))
                            && preset.color(cx.tokens().dark) == picked
                    });
                    let value = preset.map_or_else(|| picked.to_hex(), Accent::to_string);
                    this.commit(value, cx);
                }
            }
        })
        .detach();
        picker
    }

    /// Says in the empty field of a list what belongs there.
    pub fn set_placeholder(
        &self,
        text: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Kind::List(field) = &self.kind {
            field.update(cx, |field, cx| field.set_placeholder(text, window, cx));
        }
    }

    /// Whether it needs a line of its own, below the text of the setting.
    pub fn is_wide(&self) -> bool {
        matches!(
            self.kind,
            Kind::Entries(_)
                | Kind::Currencies(_)
                | Kind::Providers(_)
                | Kind::Apps { is_open: true, .. }
        )
    }

    /// What to show below the setting, over the whole width.
    pub(super) fn below(&self, cx: &App) -> Option<AnyView> {
        if let Some(rates) = &self.rates {
            return Some(rates.clone().into());
        }
        if let Some(credits) = &self.credits {
            return Some(credits.clone().into());
        }
        let setup = self.setup.as_ref()?;
        (!setup.read(cx).is_empty()).then(|| setup.clone().into())
    }

    /// What is wrong with the last value entered.
    pub fn error(&self) -> Option<SharedString> {
        self.error.clone()
    }

    /// Why the setting has no effect right now, in which case its control is disabled.
    pub fn unavailable(&self, cx: &App) -> Option<&'static str> {
        if self.setting.id != WINDOW_OPACITY || cx.tokens().glass {
            None
        } else if theme::blur_supported(cx) {
            Some("Turn on Translucent window first.")
        } else {
            Some("This desktop does not blur windows.")
        }
    }

    /// What to say about the setting instead of its description, if there is something.
    pub fn note(&self, cx: &App) -> Option<SharedString> {
        if self.setting.id == GLASS && !theme::blur_supported(cx) {
            return Some("This desktop does not blur windows, so they stay solid.".into());
        }
        if let Kind::DefaultApp(app) = &self.kind {
            return app.read(cx).note();
        }
        if let Some(layouts) = &self.layouts {
            return Some(format!("{} {layouts}", self.setting.description).into());
        }
        let unavailable = self.unavailable(cx).map(Into::into);
        unavailable
            .or_else(|| layout::note(&self.setting.id, cx))
            .or_else(|| music_providers::note(&self.setting.id, cx))
    }

    /// Gives the control the keyboard. Works before the control was drawn, too.
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.kind {
            Kind::Text(field) | Kind::Path(field) | Kind::Number(field) | Kind::List(field) => {
                field.update(cx, |field, cx| field.focus(window, cx));
            }
            Kind::Select(select) => {
                select.update(cx, |select, cx| select.focus(window, cx));
            }
            Kind::Shortcut(field) | Kind::Command(field) => {
                field.focus_handle(cx).focus(window, cx);
            }
            Kind::Color(picker) => picker.focus_handle(cx).focus(window, cx),
            Kind::Entries(list) => list.update(cx, |list, cx| list.focus(window, cx)),
            Kind::Currencies(list) => list.update(cx, |list, cx| list.focus(window, cx)),
            Kind::Providers(list) => list.update(cx, |list, cx| list.focus(window, cx)),
            Kind::Unknown => {}
            // Each of these is drawn with this handle.
            Kind::Toggle
            | Kind::Slider(_)
            | Kind::Segments
            | Kind::Apps { .. }
            | Kind::SongService(_)
            | Kind::SongSource(_)
            | Kind::DefaultApp(_)
            | Kind::Linked(_)
            | Kind::Device(_)
            | Kind::Theme
            | Kind::Accent(_) => {
                self.focus.focus(window, cx);
            }
        }
    }

    fn value(&self, _: &App) -> Option<Value> {
        self.values.get(&self.setting.id)
    }

    /// What the widget should show.
    fn wanted(&self, cx: &App) -> Shown {
        Shown {
            value: self.value(cx),
            dark: cx.tokens().dark,
        }
    }

    /// Notes whether the widget shows the value of the store. If it shows another form of it, such
    /// as "7.4" for a whole number, or came by the value in another way, it is updated.
    fn note_shown(&mut self, cx: &App) {
        let wanted = self.wanted(cx);
        let value = wanted.value.as_ref();
        let shows = match &self.kind {
            Kind::Text(field) | Kind::Path(field) | Kind::Number(field) => {
                field.read(cx).value() == value.map(as_text).unwrap_or_default().as_str()
            }
            Kind::Slider(slider) => {
                let number = f64::from(slider.read(cx).value().start());
                value == Some(&self.number_value(number, cx))
            }
            Kind::Select(select) => {
                let index = match &self.setting.kind {
                    SettingKind::Choice { options } => option_index(options, value),
                    _ => None,
                };
                select.read(cx).selected_value().copied() == index
            }
            Kind::Color(picker) | Kind::Accent(picker) => {
                let color = as_accent(value).map(|accent| accent.color(wanted.dark));
                picker.read(cx).value().map(theme::to_rgb) == color
            }
            Kind::Shortcut(field) => field.read(cx).value() == as_shortcut(value),
            Kind::Toggle
            | Kind::Segments
            | Kind::Command(_)
            | Kind::Apps { .. }
            | Kind::List(_)
            | Kind::Entries(_)
            | Kind::Currencies(_)
            | Kind::Providers(_)
            | Kind::SongService(_)
            | Kind::SongSource(_)
            | Kind::DefaultApp(_)
            | Kind::Linked(_)
            | Kind::Device(_)
            | Kind::Unknown
            | Kind::Theme => true,
        };
        self.shown = shows.then_some(wanted);
    }

    /// Stores a value, or says why it cannot be.
    pub(super) fn commit(&mut self, value: impl Into<Value>, cx: &mut Context<Self>) {
        self.store(value.into(), cx);
        cx.notify();
    }

    fn store(&mut self, value: Value, cx: &App) {
        self.typing = None;
        if self.values.get(&self.setting.id).as_ref() == Some(&value) {
            self.draft = false;
            self.error = None;
            self.note_shown(cx);
            return;
        }
        match self.values.set(&self.setting.id, value) {
            Ok(()) => {
                self.draft = false;
                self.error = None;
                self.note_shown(cx);
            }
            Err(reason) => {
                self.draft = true;
                self.error = Some(reason.into());
            }
        }
    }

    fn commit_draft(&mut self, cx: &App) {
        if !self.draft {
            return;
        }
        match &self.kind {
            Kind::Text(field) | Kind::Path(field) => {
                let text = field.read(cx).value().to_string();
                self.store(text.into(), cx);
            }
            Kind::Number(field) => match field.read(cx).value().trim().parse::<f64>() {
                Ok(number) if number.is_finite() => {
                    let value = self.number_value(number, cx);
                    self.store(value, cx);
                }
                _ => {
                    self.typing = None;
                    self.error = Some("Enter a number.".into());
                }
            },
            _ => {}
        }
    }

    fn commit_number(&mut self, number: f64, cx: &mut Context<Self>) {
        let value = self.number_value(number, cx);
        self.commit(value, cx);
    }

    /// A number as the field stores it: rounded to a step, and whole if the field is.
    fn number_value(&self, number: f64, cx: &App) -> Value {
        let whole = matches!(self.value(cx), Some(Value::Integer(_)));
        let number = match &self.setting.kind {
            // The sliders count in single precision.
            SettingKind::Number { min, max, step, .. } if *step > 0.0 => {
                // The slider's own steps can be larger than what the wheel does.
                let step = match (&self.kind, self.notch(whole)) {
                    (Kind::Slider(_), Some(notch)) => notch.min(*step),
                    _ => *step,
                };
                let stepped = min + ((number - min) / step).round() * step;
                let clean = (stepped * 1e6).round() / 1e6;
                if (*min..=*max).contains(&number) {
                    clean.clamp(*min, *max)
                } else {
                    // The store explains the limits.
                    number
                }
            }
            _ => number,
        };
        if whole {
            Value::Integer(number.round() as i64)
        } else {
            Value::Float(number)
        }
    }

    /// How far Ctrl and a notch of the wheel go: a percent where the number is shown in percent, else a
    /// step of the setting.
    fn notch(&self, whole: bool) -> Option<f64> {
        match &self.setting.kind {
            SettingKind::Number { min, max, unit, .. }
                if !whole && crate::ui::is_share(*min, *max, unit) =>
            {
                Some(0.01)
            }
            SettingKind::Number { step, .. } => Some(*step),
            _ => None,
        }
    }

    fn choose(&mut self, index: usize, cx: &mut Context<Self>) {
        if let SettingKind::Choice { options } = &self.setting.kind
            && let Some((value, _)) = options.get(index)
        {
            self.commit(value.clone(), cx);
        }
    }

    fn reset(&mut self, cx: &mut Context<Self>) {
        self.typing = None;
        self.draft = false;
        self.error = None;
        if let Err(error) = self.values.reset(&self.setting.id) {
            self.error = Some(error.into());
        }
        // The store may have had the default all along, under an entry it rejected.
        self.shown = None;
        cx.notify();
    }

    fn items(&self, cx: &App) -> Vec<Value> {
        match self.value(cx) {
            Some(Value::Array(items)) => items,
            _ => Vec::new(),
        }
    }

    fn add_item(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Kind::List(field) = &self.kind else {
            return;
        };
        let field = field.clone();
        let text = field.read(cx).value().trim().to_owned();
        if text.is_empty() {
            return;
        }
        let mut items = self.items(cx);
        items.push(text.into());
        self.commit(items, cx);
        if self.error.is_none() {
            field.update(cx, |field, cx| field.set_value("", window, cx));
        }
    }

    fn remove_item(&mut self, index: usize, cx: &mut Context<Self>) {
        let mut items = self.items(cx);
        if index < items.len() {
            items.remove(index);
            self.commit(items, cx);
        }
    }

    /// Opens the system's file dialog, at the end of which the path chosen is stored.
    fn browse(&mut self, directory: bool, cx: &mut Context<Self>) {
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: !directory,
            directories: directory,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn(async move |this, cx| {
            let result = answer.await;
            // Fails when the window was closed in the meantime.
            let _ = this.update(cx, |this, cx| match result {
                Ok(Ok(Some(paths))) => {
                    if let Some(path) = paths.first() {
                        this.commit(path.to_string_lossy().into_owned(), cx);
                    }
                }
                Ok(Err(error)) => {
                    log::warn!("no file dialog: {error}");
                    this.error = Some("The file dialog could not be opened.".into());
                    cx.notify();
                }
                // Cancelled.
                Ok(Ok(None)) | Err(_) => {}
            });
        })
        .detach();
    }

    /// Shows a value of the store in the widgets that keep their own state.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let wanted = self.wanted(cx);
        if self.draft || self.shown.as_ref() == Some(&wanted) {
            return;
        }
        let value = wanted.value.clone();
        self.shown = Some(wanted);
        match &self.kind {
            Kind::Text(field) | Kind::Path(field) | Kind::Number(field) => {
                let text = value.as_ref().map(as_text).unwrap_or_default();
                field.update(cx, |field, cx| field.set_value(text, window, cx));
            }
            Kind::Slider(slider) => {
                if let Some(number) = value.as_ref().and_then(as_number) {
                    slider.update(cx, |slider, cx| {
                        slider.set_value(number as f32, window, cx);
                    });
                }
            }
            Kind::Select(select) => {
                if let SettingKind::Choice { options } = &self.setting.kind {
                    let index = option_index(options, value.as_ref()).map(IndexPath::new);
                    select.update(cx, |select, cx| {
                        select.set_selected_index(index, window, cx);
                    });
                }
            }
            Kind::Color(picker) | Kind::Accent(picker) => {
                if let Some(accent) = as_accent(value.as_ref()) {
                    let color = theme::color(accent.color(cx.tokens().dark));
                    picker.update(cx, |picker, cx| picker.set_value(color, window, cx));
                }
            }
            Kind::Shortcut(field) => {
                let shortcut = as_shortcut(value.as_ref());
                field.update(cx, |field, cx| field.set_value(shortcut, cx));
            }
            // It draws what the store has, too.
            Kind::Entries(list) => list.update(cx, |_, cx| cx.notify()),
            Kind::Currencies(list) => list.update(cx, |_, cx| cx.notify()),
            Kind::Providers(list) => list.update(cx, |_, cx| cx.notify()),
            Kind::SongService(service) => service.update(cx, |_, cx| cx.notify()),
            Kind::SongSource(button) => {
                let chosen = value.as_ref().and_then(Value::as_str);
                let chosen = chosen.unwrap_or_default().to_owned();
                button.update(cx, |button, cx| button.set_chosen(chosen, cx));
            }
            Kind::Apps { list, .. } => {
                let apps = texts(value.as_ref());
                list.update(cx, |list, cx| list.set_entries(apps, cx));
            }
            Kind::Command(_)
            | Kind::DefaultApp(_)
            | Kind::Toggle
            | Kind::Segments
            | Kind::List(_)
            | Kind::Linked(_)
            | Kind::Device(_)
            | Kind::Unknown
            | Kind::Theme => {}
        }
    }

    /// The element around a widget that the Kit gives a focus handle of its own: when
    /// [`Self::focus`] gets the keyboard, it hands it on to the widget, unless that is disabled.
    fn focus_scope(&self, disabled: bool) -> Div {
        let focus = self.focus.clone();
        div()
            .relative()
            .track_focus(&self.focus)
            .on_prepaint(move |_, window, cx| {
                if !disabled && focus.is_focused(window) {
                    // The widget can be reached once this frame is done.
                    window.defer(cx, move |window, cx| {
                        if focus.is_focused(window) {
                            window.focus_next(cx);
                        }
                    });
                }
            })
    }

    fn render_kind(
        &self,
        value: Option<&Value>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let title = SharedString::from(self.setting.title.clone());
        let id = SharedString::from(self.setting.id.clone());
        let tokens = cx.tokens();
        match &self.kind {
            Kind::Toggle => self
                .focus_scope(false)
                .child(
                    Switch::new(id)
                        .checked(value.and_then(Value::as_bool).unwrap_or_default())
                        .accessibility_label(title)
                        .on_change(cx.listener(|this, on: &bool, _, cx| this.commit(*on, cx))),
                )
                .into_any_element(),
            Kind::Text(field) => div()
                .w(u(WIDTH))
                .keeps_field_menu()
                .child(
                    Input::new(field)
                        .id(id)
                        .aria_label(title)
                        .text_size(u(text::BODY))
                        .when(self.setting.kind == SettingKind::Secret, Input::mask_toggle),
                )
                .into_any_element(),
            Kind::Path(field) => {
                let directory = self.setting.kind == SettingKind::Path { directory: true };
                div()
                    .w(u(WIDTH))
                    .flex()
                    .gap(u(4.0))
                    .child(
                        div().flex_1().min_w_0().keeps_field_menu().child(
                            Input::new(field)
                                .id(id)
                                .aria_label(title)
                                .text_size(u(text::BODY)),
                        ),
                    )
                    .child(
                        Button::new("browse")
                            .outline()
                            .icon(icon("folder-open", 16.0, tokens.text_secondary))
                            .tooltip(if directory {
                                "Choose a folder"
                            } else {
                                "Choose a file"
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.browse(directory, cx);
                            })),
                    )
                    .into_any_element()
            }
            Kind::Slider(slider) => {
                let shown = f64::from(slider.read(cx).value().start());
                let disabled = self.unavailable(cx).is_some();
                let whole = matches!(self.value(cx), Some(Value::Integer(_)));
                let notch = self.notch(whole).filter(|_| !disabled);
                self.focus_scope(disabled)
                    .when(disabled, |this| this.opacity(DISABLED))
                    .w(u(WIDTH))
                    .flex()
                    .items_center()
                    .gap(u(12.0))
                    .child(
                        div().flex_1().child(crate::ui::wheel_slider(
                            slider,
                            notch,
                            Slider::new(slider)
                                .disabled(disabled)
                                .accessibility_label(title),
                            cx,
                        )),
                    )
                    .child(
                        div()
                            // The slider gives way to a long one, such as "192 kbit/s".
                            .min_w(u(56.0))
                            .flex_none()
                            .whitespace_nowrap()
                            .text_right()
                            .text_color(tokens.text_secondary)
                            .child(self.number_label(shown)),
                    )
                    .into_any_element()
            }
            Kind::Number(field) => {
                let unit = match &self.setting.kind {
                    SettingKind::Number { unit, .. } if !unit.is_empty() => {
                        Some(SharedString::from(unit.clone()))
                    }
                    _ => None,
                };
                div()
                    .w(u(WIDTH - 72.0))
                    .keeps_field_menu()
                    .child(
                        NumberInput::new(field)
                            .accessibility_label(title)
                            .text_size(u(text::BODY))
                            .when_some(unit, |this, unit| {
                                this.suffix(div().text_color(tokens.text_tertiary).child(unit))
                            }),
                    )
                    .into_any_element()
            }
            Kind::Segments => {
                let SettingKind::Choice { options } = &self.setting.kind else {
                    return div().into_any_element();
                };
                let selected = option_index(options, value);
                let labels = options
                    .iter()
                    .map(|(_, label)| label.clone().into())
                    .collect();
                let this = cx.entity();
                Segmented::new(id, title, labels, selected)
                    .track_focus(&self.focus)
                    .on_change(move |index, _, cx| {
                        this.update(cx, |this, cx| this.choose(index, cx));
                    })
                    .into_any_element()
            }
            Kind::Select(select) => div()
                .w(u(WIDTH))
                .child(
                    Select::new(select)
                        .id(id)
                        .accessibility_label(title)
                        .text_size(u(text::BODY)),
                )
                .into_any_element(),
            Kind::Shortcut(field) | Kind::Command(field) => field.clone().into_any_element(),
            Kind::Apps { list, is_open } => self.render_apps(list, *is_open, cx),
            Kind::Color(picker) => {
                let color = picker.read(cx).value();
                crate::ui::color_button(picker, color, false, Vec::new(), title, window, cx)
                    .into_any_element()
            }
            Kind::List(field) => {
                let items = self.items(cx);
                let tokens = cx.tokens();
                div()
                    .w(u(WIDTH))
                    .flex()
                    .flex_col()
                    .gap(u(2.0))
                    .children(items.iter().enumerate().map(|(index, item)| {
                        let text = SharedString::from(as_text(item));
                        let entry = item.clone();
                        div()
                            .id(("item", index))
                            .test_support()
                            .flex()
                            .items_center()
                            .gap(u(4.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .pl(u(12.0))
                                    .child(text.clone()),
                            )
                            .child(
                                Button::new(("remove", index))
                                    .ghost()
                                    .small()
                                    .icon(icon("x", 14.0, tokens.text_secondary))
                                    .accessibility_label(format!("Remove {text}"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.remove_item(index, cx);
                                    })),
                            )
                            .entry_menu_of(
                                cx.weak_entity(),
                                None,
                                |_, _, _| {},
                                move |this, menu, _, _| {
                                    let (item, entry) =
                                        (PopupMenuItem::new("Remove").danger(), entry.clone());
                                    menu.item(does(this, item, move |this, _, cx| {
                                        if let Some(at) = place_of(&this.items(cx), index, &entry) {
                                            this.remove_item(at, cx);
                                        }
                                    }))
                                },
                            )
                    }))
                    .child(
                        div()
                            .flex()
                            .gap(u(4.0))
                            .child(
                                div().flex_1().min_w_0().keeps_field_menu().child(
                                    Input::new(field)
                                        .id(id)
                                        .aria_label(title)
                                        .text_size(u(text::BODY)),
                                ),
                            )
                            .child(
                                Button::new("add")
                                    .outline()
                                    .icon(icon("plus", 16.0, tokens.text_secondary))
                                    .tooltip("Add")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.add_item(window, cx);
                                    })),
                            ),
                    )
                    .into_any_element()
            }
            Kind::Entries(list) => div()
                .flex_1()
                .min_w_0()
                .child(list.clone())
                .into_any_element(),
            Kind::Currencies(list) => div()
                .flex_1()
                .min_w_0()
                .child(list.clone())
                .into_any_element(),
            Kind::Providers(list) => div()
                .flex_1()
                .min_w_0()
                .child(list.clone())
                .into_any_element(),
            Kind::SongService(service) => self
                .focus_scope(false)
                .child(service.clone())
                .into_any_element(),
            Kind::DefaultApp(app) => self
                .focus_scope(false)
                .child(app.clone())
                .into_any_element(),
            Kind::SongSource(button) => self
                .focus_scope(false)
                .child(button.clone())
                .into_any_element(),
            Kind::Linked(owner) => {
                let owner = *owner;
                let id = self.setting.id.clone();
                self.focus_scope(false)
                    .flex()
                    .items_center()
                    .gap(u(12.0))
                    .child(
                        div()
                            .max_w(u(WIDTH))
                            .truncate()
                            .text_color(tokens.text_secondary)
                            .child(linked::summary(&self.setting.id, cx)),
                    )
                    .child(
                        Button::new(SharedString::from(format!("open-{id}")))
                            .outline()
                            .small()
                            .accessibility_label(format!("{title}: {}", owner.button()))
                            .child(div().text_size(u(text::BODY)).child(owner.button()))
                            .on_click(move |_, _, cx| owner.open(&id, cx)),
                    )
                    .into_any_element()
            }
            Kind::Device(device) => {
                let (device, stored) = (*device, value.cloned());
                let name = device.name(value, cx);
                let this = cx.weak_entity();
                self.focus_scope(false)
                    .max_w(u(WIDTH))
                    .child(
                        Button::new(id)
                            .outline()
                            .w_full()
                            .dropdown_caret(true)
                            .accessibility_label(format!("{title}: {name}"))
                            .child(div().text_size(u(text::BODY)).truncate().child(name))
                            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                                let menu = menu.max_h(px(400.0)).scrollable(true);
                                let choices = device.choices(stored.as_ref(), cx);
                                choices.into_iter().fold(menu, |menu, (choice, name)| {
                                    let this = this.clone();
                                    let is_stored = choice.as_deref()
                                        == stored.as_ref().and_then(Value::as_str);
                                    let choose =
                                        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                                            // Fails only while the window is being closed.
                                            let _ = this.update(cx, |this, cx| match &choice {
                                                Some(value) => this.commit(value.clone(), cx),
                                                None => this.reset(cx),
                                            });
                                        };
                                    menu.item(
                                        PopupMenuItem::new(name)
                                            .checked(is_stored)
                                            .on_click(choose),
                                    )
                                })
                            }),
                    )
                    .into_any_element()
            }
            Kind::Unknown => div()
                .text_color(tokens.text_secondary)
                .child("Only in the settings file")
                .into_any_element(),
            Kind::Theme => {
                let appearance = Services::global(cx).settings.get::<Appearance>();
                appearance::theme_picker(&appearance, &self.focus, cx)
            }
            Kind::Accent(picker) => {
                let appearance = Services::global(cx).settings.get::<Appearance>();
                appearance::accent_picker(&appearance, picker, &self.focus, window, cx)
            }
        }
    }

    /// How many applications there are, or all of them.
    fn render_apps(
        &self,
        list: &Entity<ListField>,
        is_open: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label = if is_open { "Done" } else { "Edit\u{2026}" };
        let toggle = Button::new("edit-apps")
            .outline()
            .small()
            .named(label)
            .accessibility_label(format!("{}: {label}", self.setting.title))
            .on_click(cx.listener(|this, _, _, cx| {
                if let Kind::Apps { is_open, .. } = &mut this.kind {
                    *is_open = !*is_open;
                    cx.notify();
                }
            }));
        if is_open {
            return self
                .focus_scope(false)
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(u(8.0))
                .child(list.clone())
                .child(div().flex().child(toggle))
                .into_any_element();
        }
        let apps = texts(self.value(cx).as_ref());
        self.focus_scope(false)
            .flex()
            .items_center()
            .gap(u(12.0))
            .child(
                div()
                    .text_color(cx.tokens().text_secondary)
                    .child(layout::summary(&apps)),
            )
            .child(toggle)
            .into_any_element()
    }

    /// Whether there is something to reset, and the button for it.
    fn can_reset(&self) -> bool {
        // Its own page resets a linked one, and to lose a list takes more than a click.
        let can_reset = !matches!(
            self.kind,
            Kind::Linked(_)
                | Kind::Entries(_)
                | Kind::Currencies(_)
                | Kind::Providers(_)
                | Kind::SongService(_)
                | Kind::DefaultApp(_)
                | Kind::Command(_)
        );
        let changed = can_reset && self.values.is_default(&self.setting.id) == Some(false);
        changed || self.draft && self.error.is_some()
    }

    /// The menu of the row of the setting. Without something to reset there is none, except for that of
    /// a shortcut.
    pub(crate) fn menu(this: &Entity<Self>, menu: PopupMenu, cx: &App) -> PopupMenu {
        let menu = match &this.read(cx).kind {
            Kind::Shortcut(field) | Kind::Command(field) => ShortcutField::menu(field, menu, cx),
            Kind::Currencies(list) => CurrencyList::menu(list, menu, cx),
            Kind::Providers(list) => ProviderList::menu(list, menu, cx),
            Kind::DefaultApp(app) => DefaultApp::menu(app, menu, cx),
            _ => menu,
        };
        if !this.read(cx).can_reset() {
            return menu;
        }
        menu.item(does(this, PopupMenuItem::new(RESET), |this, _, cx| {
            this.reset(cx);
        }))
    }

    /// The number next to a slider. A share of one reads better in percent.
    fn number_label(&self, value: f64) -> String {
        match &self.setting.kind {
            SettingKind::Number { min, max, unit, .. } if crate::ui::is_share(*min, *max, unit) => {
                percent(value)
            }
            SettingKind::Number { unit, .. } => {
                format!("{} {unit}", number(value)).trim_end().to_owned()
            }
            _ => number(value),
        }
    }
}

fn as_number(value: &Value) -> Option<f64> {
    value
        .as_float()
        .or_else(|| value.as_integer().map(|n| n as f64))
}

/// A value as a text field shows it.
fn as_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        value => as_number(value).map_or_else(|| value.to_string(), number),
    }
}

/// The texts of a list.
fn texts(value: Option<&Value>) -> Vec<String> {
    let items = value.and_then(Value::as_array);
    items.into_iter().flatten().map(as_text).collect()
}

fn as_shortcut(value: Option<&Value>) -> Option<Shortcut> {
    value?.as_str()?.parse().ok()
}

fn as_accent(value: Option<&Value>) -> Option<Accent> {
    value?.as_str()?.parse().ok()
}

/// Whether the options are few and short enough to stand next to each other.
fn fits_in_a_row(options: &[(Value, String)]) -> bool {
    let letters = options.iter().map(|(_, label)| label.chars().count());
    options.len() <= MAX_SEGMENTS && letters.sum::<usize>() <= MAX_LETTERS
}

/// The option with this value. A whole number may be stored as either kind of number.
fn option_index(options: &[(Value, String)], value: Option<&Value>) -> Option<usize> {
    let value = value?;
    options.iter().position(|(option, _)| {
        option == value || as_number(option).is_some_and(|n| Some(n) == as_number(value))
    })
}

impl Render for SettingControl {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let value = self.value(cx);
        if !self.draft && self.shown.as_ref() != Some(&self.wanted(cx)) {
            // The widgets are views of their own and must not change while this one is drawn.
            cx.defer_in(window, |this, window, cx| {
                this.sync(window, cx);
                cx.notify();
            });
        }
        let can_reset = self.can_reset();
        let control = self.render_kind(value.as_ref(), window, cx);
        let color = cx.tokens().text_secondary;
        div()
            .id("setting-control")
            .test_support()
            .max_w_full()
            .when(self.is_wide(), |this| this.w_full())
            .flex()
            .items_center()
            .gap(u(8.0))
            .text_size(u(text::BODY))
            .when(can_reset, |this| {
                this.child(
                    Button::new(SharedString::from(format!("reset-{}", self.setting.id)))
                        .ghost()
                        .small()
                        .icon(icon("rotate-ccw", 14.0, color))
                        .tooltip(RESET)
                        .accessibility_label(format!("Reset {} to default", self.setting.title))
                        .on_click(cx.listener(|this, _, _, cx| this.reset(cx))),
                )
            })
            .child(control)
            .entry_menu_of(
                cx.weak_entity(),
                None,
                |_, _, _| {},
                |this, menu, _, cx| Self::menu(this, menu, cx),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use crate::app;
    use core::prelude::v1::test;
    use deck_core::paths::Paths;
    use deck_core::settings::SettingsStore;
    use gpui_kit::TestAppContext;
    use gpui_kit::base::Root;

    /// The control of a setting in a window.
    fn control_of(
        id: &str,
        settings: &SettingsStore,
        cx: &mut TestAppContext,
    ) -> Entity<SettingControl> {
        let mut settings = settings.all_descriptors().into_iter();
        let setting = settings.find(|setting| setting.id == id).unwrap();
        let mut control = None;
        cx.open_window(size(px(600.0), px(200.0)), |window, cx| {
            let entity = cx.new(|cx| SettingControl::new(setting, window, cx));
            control = Some(entity.clone());
            Root::new(entity, window, cx)
        });
        control.unwrap()
    }

    #[gpui_kit::test]
    fn the_shortcut_of_the_palette_takes_its_option_along(cx: &mut TestAppContext) {
        let settings = SettingsStore::in_memory();
        let (services, requests) = Services::new(Paths::with_root("/nowhere"), settings.clone());
        let shortcuts = services.shortcuts.clone();
        cx.update(|cx| app::install(services, requests, cx));
        let control = control_of(PALETTE_SHORTCUT, &settings, cx);
        let palette = TOGGLE_PALETTE.into();
        let record = |keys: &str, cx: &mut TestAppContext| {
            let keys: Option<Shortcut> = as_choice(keys).unwrap();
            control.update(cx, |control, cx| {
                let Kind::Shortcut(field) = &control.kind else {
                    panic!("it is a shortcut");
                };
                field.update(cx, |_, cx| cx.emit(ShortcutFieldEvent::Changed(keys)));
            });
            cx.run_until_parked();
            assert_eq!(control.read_with(cx, |it, _| it.error.clone()), None);
            assert_eq!(shortcuts.of(&palette), keys);
        };
        for next in ["F10", ""] {
            record("F13", cx);
            shortcuts.set_more_modifiers(&palette, true).unwrap();
            record(next, cx);
            assert!(!shortcuts.has_more_modifiers(&palette), "{next:?}");
            // Nor does it come back with a key that it was never switched on for.
            record("F9", cx);
            assert!(!shortcuts.has_more_modifiers(&palette));
        }
        record("F13", cx);
        shortcuts.set_more_modifiers(&palette, true).unwrap();
        control.update(cx, |control, cx| control.reset(cx));
        assert!(!shortcuts.has_more_modifiers(&palette));
        let default = deck_palette::PaletteSettings::default().toggle_shortcut;
        assert_eq!(shortcuts.of(&palette), default);
    }

    #[gpui_kit::test]
    fn the_accent_picker_follows_the_presets_and_the_theme(cx: &mut TestAppContext) {
        let settings = SettingsStore::in_memory();
        settings.set_value("appearance.theme", "dark").unwrap();
        let (services, requests) = Services::new(Paths::with_root("/nowhere"), settings.clone());
        cx.update(|cx| app::install(services, requests, cx));
        let control = control_of("appearance.accent", &settings, cx);
        let picked = |cx: &mut TestAppContext| {
            cx.run_until_parked();
            control.read_with(cx, |control, cx| match &control.kind {
                Kind::Accent(picker) => picker.read(cx).value().map(theme::to_rgb),
                _ => None,
            })
        };
        control.update(cx, |control, cx| control.commit("purple", cx));
        assert_eq!(picked(cx), Some(Accent::Purple.color(true)));
        settings.set_value("appearance.theme", "light").unwrap();
        assert_eq!(picked(cx), Some(Accent::Purple.color(false)));
        // The picker's own choice of the color of a preset is that preset.
        assert_eq!(
            settings.get_value("appearance.accent"),
            Some(Value::from("purple"))
        );
    }
}
