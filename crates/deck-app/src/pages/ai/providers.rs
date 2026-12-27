//! The providers: which one answers by default, what each needs, and whether it works.

use super::choose::{self, Kind};
use super::failure::{Failure, Fix};
use super::hub::{Hub, Lack, Place, ProviderInfo, State, service_problem};
use super::parts::{beside, labeled, menu_item};
use super::picker::{Choice, Picker, PickerEvent};
use crate::pages::settings::SettingControl;
use crate::services::{Services, sentence};
use crate::shell::page_width;
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{EntryMenu as _, ROW_INSET, SectionHeader, Segmented, confirm, does, icon};
use deck_ai::{
    AiSettings, BackendConfig, ChatEvent, ChatHandle, ChatRequest, CommandConfig, HarnessConfig,
    OpenAiConfig, OutputFormat, ProviderConfig, ToolAccess, check_command_line, join_command_line,
    split_command_line,
};
use gpui_kit::base::{ElementExt as _, TestSupportExt as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// How long after the last key a text is taken over.
const TYPING_PAUSE: Duration = Duration::from_millis(600);
/// The room for the control beside a label, in design pixels.
const CONTROL: f32 = 280.0;
/// The width of the page, in design pixels, below which a control is under its label.
const NARROW_BELOW: f32 = 560.0;

/// A text of a provider that can be changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Field {
    Name,
    Address,
    Command,
    Model,
    Program,
    Arguments,
}

impl Field {
    /// The fields of a kind of backend.
    fn of(backend: &BackendConfig) -> &'static [Self] {
        match backend {
            BackendConfig::Anthropic(_) | BackendConfig::OpenAi(_) => {
                &[Self::Name, Self::Address, Self::Model]
            }
            BackendConfig::Harness(_) => &[Self::Model, Self::Arguments, Self::Program],
            BackendConfig::Command(_) => &[Self::Name, Self::Command, Self::Model],
            BackendConfig::Unreadable(_) => &[],
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::Address => "Address",
            Self::Command => "Command",
            Self::Model => "Model",
            Self::Program => "Program",
            Self::Arguments => "Extra arguments",
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Self::Name => "",
            Self::Address => "Include the version, such as https://example.com/v1.",
            Self::Command => {
                "Gets the question on its standard input. With {prompt}, it is on the command line \
                 instead, where other users of this computer can read it."
            }
            Self::Model => "Leave empty to use the tool's default.",
            Self::Program => "Set a path if the tool is not found automatically.",
            Self::Arguments => {
                "Added to the command line for every question. They can undo the permissions."
            }
        }
    }

    fn placeholder(self) -> &'static str {
        match self {
            Self::Address => "https://example.com/v1",
            Self::Command => "llm",
            Self::Program => "Path to the program",
            Self::Model => "Default",
            Self::Name | Self::Arguments => "",
        }
    }

    fn read(self, config: &ProviderConfig) -> String {
        match (self, &config.backend) {
            (Self::Name, _) => config.name.clone(),
            (Self::Model, _) => config.model.clone(),
            (Self::Address, BackendConfig::Anthropic(own)) => own.base_url.clone(),
            (Self::Address, BackendConfig::OpenAi(own)) => own.base_url.clone(),
            (Self::Command, BackendConfig::Command(own)) => own.command.clone(),
            (Self::Program, BackendConfig::Harness(own)) => own.program.clone(),
            (Self::Arguments, BackendConfig::Harness(own)) => join_command_line(&own.extra_args),
            _ => String::new(),
        }
    }

    /// Changes the provider, or says why the text cannot be used.
    fn write(self, typed: &str, config: &mut ProviderConfig) -> Result<(), SharedString> {
        let typed = typed.trim();
        match (self, &mut config.backend) {
            (Self::Name, _) if typed.is_empty() => return Err("Enter a name.".into()),
            (Self::Name, _) => typed.clone_into(&mut config.name),
            (Self::Model, _) => typed.clone_into(&mut config.model),
            (Self::Address, backend) => {
                check_address(typed)?;
                let typed = typed.trim_end_matches('/').to_owned();
                // What was allowed counts for the server it was allowed for.
                match backend {
                    BackendConfig::Anthropic(own) if own.base_url != typed => {
                        own.base_url = typed;
                        own.allow_unencrypted_key = false;
                    }
                    BackendConfig::OpenAi(own) if own.base_url != typed => {
                        own.base_url = typed;
                        own.allow_unencrypted_key = false;
                    }
                    _ => {}
                }
            }
            (Self::Command, BackendConfig::Command(own)) => {
                if typed.is_empty() {
                    return Err("Enter a program to run.".into());
                }
                check_command_line(typed).map_err(|problem| sentence(&problem))?;
                typed.clone_into(&mut own.command);
            }
            (Self::Program, BackendConfig::Harness(own)) => typed.clone_into(&mut own.program),
            (Self::Arguments, BackendConfig::Harness(own)) => {
                own.extra_args = split_command_line(typed).map_err(|problem| sentence(&problem))?;
            }
            _ => {}
        }
        Ok(())
    }
}

fn check_address(typed: &str) -> Result<(), &'static str> {
    if typed.is_empty() {
        return Err("Enter the address of the server.");
    }
    let rest = typed
        .strip_prefix("https://")
        .or_else(|| typed.strip_prefix("http://"))
        .ok_or("Start the address with https:// or http://.")?;
    if rest.is_empty() || rest.starts_with('/') || rest.contains(char::is_whitespace) {
        return Err("Enter the address of a server.");
    }
    Ok(())
}

struct Entry {
    field: Field,
    input: Entity<InputState>,
    error: Option<SharedString>,
    typing: Option<Task<()>>,
}

/// The providers that belong together in the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Group {
    Ready,
    Setup,
    NotInstalled,
    Off,
}

impl Group {
    const ALL: [Self; 4] = [Self::Ready, Self::Setup, Self::NotInstalled, Self::Off];

    fn of(provider: &ProviderInfo) -> Self {
        match &provider.state {
            _ if provider.is_ready() => Self::Ready,
            State::Missing {
                lack: Lack::Program,
                ..
            } => Self::NotInstalled,
            State::Off => Self::Off,
            _ => Self::Setup,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Ready => "Ready",
            Self::Setup => "Needs setup",
            Self::NotInstalled => "Not installed",
            Self::Off => "Turned off",
        }
    }
}

/// The settings of the provider that is open.
struct Form {
    id: String,
    /// Where its row was when it was opened. It stays there, whatever the settings change.
    group: Group,
    /// Who answered new conversations before a key was saved here.
    default_before: Option<String>,
    entries: Vec<Entry>,
    key: Entity<InputState>,
    /// A key is being entered although there is one.
    replacing: bool,
    key_error: Option<SharedString>,
    test: Option<Test>,
}

enum Test {
    Running {
        answer: String,
        since: Instant,
        /// Ends the answer when it is dropped.
        _handle: ChatHandle,
        _events: Task<()>,
    },
    Worked {
        answer: SharedString,
        took: Duration,
    },
    Failed(Failure),
}

/// A button that opens a list.
struct Opener {
    focus: FocusHandle,
    bounds: Rc<Cell<Bounds<Pixels>>>,
}

impl Opener {
    fn new(cx: &App) -> Self {
        Self {
            focus: cx.focus_handle(),
            bounds: Rc::default(),
        }
    }
}

/// See the module.
pub struct ProvidersView {
    hub: Entity<Hub>,
    form: Option<Form>,
    prompt: Entity<TextareaState>,
    prompt_typing: Option<Task<()>>,
    controls: Vec<(SharedString, SharedString, Entity<SettingControl>)>,
    picker: Option<(Kind, Entity<Picker>)>,
    provider_button: Opener,
    model_button: Opener,
    scroll: ScrollHandle,
    /// The provider whose row comes to the top as soon as it is in the list.
    scroll_to: Option<String>,
    focus: FocusHandle,
    /// There is no room for a control beside its text.
    narrow: bool,
}

impl ProvidersView {
    /// The providers, with one of them open.
    pub fn new(
        hub: Entity<Hub>,
        open: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let services = Services::global(cx).clone();
        let settings: AiSettings = services.settings.get();
        let prompt = cx.new(|cx| {
            let mut field = TextareaState::new(window, cx)
                .auto_grow(2, 8)
                .placeholder("None");
            field.set_value(settings.system_prompt, window, cx);
            field
        });
        cx.subscribe(&prompt, |this, _, event, cx| match event {
            InputEvent::Change => {
                this.prompt_typing = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(TYPING_PAUSE).await;
                    let _ = this.update(cx, |this, cx| this.commit_prompt(cx));
                }));
            }
            InputEvent::Blur => this.commit_prompt(cx),
            _ => {}
        })
        .detach();
        // Closing the window right after typing must not lose the text.
        cx.on_release(|this, cx| {
            if this.prompt_typing.is_some() {
                this.commit_prompt(cx);
            }
            this.commit_form(cx);
        })
        .detach();
        cx.observe_in(&hub, window, |this, hub, window, cx| {
            if let Some(picker) = &this.picker {
                this.refresh_picker(picker.0, &picker.1.clone(), cx);
            }
            if let Place::Providers(Some(id)) = hub.read(cx).place().clone()
                && this.form.as_ref().is_none_or(|form| form.id != id)
            {
                this.open(&id, window, cx);
            }
            cx.notify();
        })
        .detach();
        let controls = ["show_thinking", "max_tokens"]
            .into_iter()
            .filter_map(|key| {
                let setting = services
                    .settings
                    .all_descriptors()
                    .into_iter()
                    .find(|setting| setting.section == "ai" && setting.key == key)?;
                let (title, text) = (setting.title.clone(), setting.description.clone());
                let control = cx.new(|cx| SettingControl::new(setting, window, cx));
                Some((title.into(), text.into(), control))
            })
            .collect();
        let mut this = Self {
            hub,
            form: None,
            prompt,
            prompt_typing: None,
            controls,
            picker: None,
            provider_button: Opener::new(cx),
            model_button: Opener::new(cx),
            scroll: ScrollHandle::new(),
            scroll_to: None,
            focus: cx.focus_handle(),
            narrow: false,
        };
        if let Some(id) = open {
            this.open(&id, window, cx);
        }
        this
    }

    /// What gets the keyboard.
    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    fn commit_prompt(&mut self, cx: &mut App) {
        self.prompt_typing = None;
        let typed = self.prompt.read(cx).value().to_string();
        self.hub.read(cx).change_settings(|settings| {
            if settings.system_prompt != typed {
                settings.system_prompt = typed;
            }
        });
    }

    /// Shows the settings of a provider.
    fn open(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_form(cx);
        let settings: AiSettings = Services::global(cx).settings.get();
        let Some(config) = settings.provider(id).cloned() else {
            self.form = None;
            return;
        };
        let entries = Field::of(&config.backend)
            .iter()
            .map(|field| {
                let field = *field;
                let input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(field.placeholder())
                        .default_value(field.read(&config))
                });
                cx.subscribe(&input, move |this, _, event, cx| match event {
                    InputEvent::Change => {
                        let task = cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(TYPING_PAUSE).await;
                            let _ = this.update(cx, |this, cx| this.commit(field, cx));
                        });
                        if let Some(entry) = this.entry(field) {
                            entry.typing = Some(task);
                        }
                    }
                    InputEvent::Blur | InputEvent::PressEnter { .. } => this.commit(field, cx),
                    InputEvent::Focus => {}
                })
                .detach();
                Entry {
                    field,
                    input,
                    error: None,
                    typing: None,
                }
            })
            .collect();
        let key = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Paste the key")
                .masked(true)
        });
        cx.subscribe_in(&key, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.save_key(window, cx);
            } else if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        let known = self.hub.read(cx).provider(id);
        self.form = Some(Form {
            id: id.to_owned(),
            // One that was added a moment ago is not known yet.
            group: known.map_or(Group::Setup, Group::of),
            default_before: None,
            entries,
            key,
            replacing: false,
            key_error: None,
            test: None,
        });
        self.scroll_to = Some(id.to_owned());
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.commit_form(cx);
        self.form = None;
        self.hub
            .update(cx, |hub, cx| hub.go(Place::Providers(None), cx));
        cx.notify();
    }

    fn entry(&mut self, field: Field) -> Option<&mut Entry> {
        let entries = &mut self.form.as_mut()?.entries;
        entries.iter_mut().find(|entry| entry.field == field)
    }

    fn commit_form(&mut self, cx: &mut App) {
        let Some(form) = &mut self.form else {
            return;
        };
        for entry in &mut form.entries {
            if entry.typing.is_some() {
                Self::commit_entry(&self.hub, &form.id, entry, cx);
            }
        }
    }

    fn commit(&mut self, field: Field, cx: &mut Context<Self>) {
        let hub = self.hub.clone();
        let Some(id) = self.form.as_ref().map(|form| form.id.clone()) else {
            return;
        };
        if let Some(entry) = self.entry(field) {
            Self::commit_entry(&hub, &id, entry, cx);
            cx.notify();
        }
    }

    fn commit_entry(hub: &Entity<Hub>, id: &str, entry: &mut Entry, cx: &App) {
        entry.typing = None;
        let typed = entry.input.read(cx).value();
        let settings: AiSettings = Services::global(cx).settings.get();
        let Some(known) = settings.provider(id) else {
            return;
        };
        if entry.field.read(known) == *typed {
            entry.error = None;
            return;
        }
        let mut changed = known.clone();
        entry.error = entry.field.write(&typed, &mut changed).err();
        if entry.error.is_none() && changed != *known {
            hub.read(cx).change_provider(id, |config| *config = changed);
        }
    }

    fn save_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &mut self.form else {
            return;
        };
        let key = form.key.read(cx).value().trim().to_owned();
        if key.is_empty() {
            return;
        }
        // Out of the field at once, whatever becomes of it.
        form.key
            .update(cx, |field, cx| field.set_value("", window, cx));
        form.key_error = None;
        form.replacing = false;
        let settings: AiSettings = Services::global(cx).settings.get();
        let default = self.hub.read(cx).default_provider();
        // Only an automatic choice changes with the key.
        form.default_before = default
            .filter(|id| settings.default_provider.trim().is_empty() && *id != form.id)
            .map(str::to_owned);
        self.with_secrets(cx, move |secrets, id| secrets.set(id, &key));
    }

    /// Shows the field for another key in place of the one that is saved.
    fn replace_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(form) = &mut self.form {
            form.replacing = true;
            form.key.update(cx, |key, cx| key.focus(window, cx));
        }
        cx.notify();
    }

    /// Opens the form of a provider, for what is shown there, unless it is open.
    fn show_form(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.form.as_ref().is_none_or(|form| form.id != id) {
            self.open(id, window, cx);
        }
    }

    fn ask_to_remove_key(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.weak_entity();
        let title = format!("Remove the key of {name}?");
        confirm(
            title,
            "You will need to enter it again.",
            "Remove key",
            window,
            cx,
            move |window, cx| {
                let _ = view.update(cx, |this, cx| {
                    // The button that had the focus goes away.
                    let focus = this.focus.clone();
                    window.defer(cx, move |window, cx| focus.focus(window, cx));
                    this.remove_key(cx);
                });
            },
        );
    }

    fn remove_key(&mut self, cx: &mut Context<Self>) {
        if let Some(form) = &mut self.form {
            form.default_before = None;
        }
        self.with_secrets(cx, |secrets, id| secrets.remove(id).map(drop));
    }

    /// Changes the file with the keys, on another thread, and shows what came of it.
    fn with_secrets(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&deck_ai::Secrets, &str) -> Result<(), deck_ai::SecretsError>
        + Send
        + 'static,
    ) {
        let Some(id) = self.form.as_ref().map(|form| form.id.clone()) else {
            return;
        };
        let registry = match Services::global(cx).ai.registry() {
            Ok(registry) => registry,
            Err(error) => {
                if let Some(form) = &mut self.form {
                    form.key_error = Some(error.to_string().into());
                }
                cx.notify();
                return;
            }
        };
        cx.spawn(async move |this, cx| {
            let changed = id.clone();
            let result = cx
                .background_executor()
                .spawn(async move { change(registry.secrets(), &changed) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(form) = this.form.as_mut().filter(|form| form.id == id) {
                    form.key_error = result.err().map(|error| error.to_string().into());
                    form.test = None;
                }
                this.hub.update(cx, |hub, cx| {
                    hub.forget_models(&id);
                    hub.refresh_providers(cx);
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn test(&mut self, cx: &mut Context<Self>) {
        self.commit_form(cx);
        let Some(id) = self.form.as_ref().map(|form| form.id.clone()) else {
            return;
        };
        let services = Services::global(cx).clone();
        if let Ok(registry) = services.ai.registry() {
            // What was typed a moment ago counts, although the service hears of it later.
            registry.configure(services.settings.get());
        }
        let name = self
            .hub
            .read(cx)
            .provider(&id)
            .map_or_else(|| id.clone().into(), ProviderInfo::title);
        let request = ChatRequest::ask("Reply with one word: ready");
        let outcome = match services.ai.chat(Some(&id), request) {
            Err(error) => {
                let problem = service_problem(&services, &error);
                Test::Failed(Failure::of_service(&error, problem, Some(&id), &name))
            }
            Ok(handle) => {
                let events = handle.events().clone();
                let task = cx.spawn(async move |this, cx| {
                    while let Ok(event) = events.recv_async().await {
                        let more = this.update(cx, |this, cx| this.tested(event, &id, &name, cx));
                        if !matches!(more, Ok(true)) {
                            break;
                        }
                    }
                });
                Test::Running {
                    answer: String::new(),
                    since: Instant::now(),
                    _handle: handle,
                    _events: task,
                }
            }
        };
        if let Some(form) = &mut self.form {
            form.test = Some(outcome);
        }
        cx.notify();
    }

    fn tested(&mut self, event: ChatEvent, id: &str, name: &str, cx: &mut Context<Self>) -> bool {
        let Some(Form {
            test: Some(test), ..
        }) = &mut self.form
        else {
            return false;
        };
        let Test::Running { answer, since, .. } = test else {
            return false;
        };
        match event {
            ChatEvent::TextDelta(delta) => {
                answer.push_str(&delta);
                return true;
            }
            ChatEvent::Done(_) => {
                // It runs, whatever was known before.
                self.hub.update(cx, |hub, cx| hub.check_servers(cx));
                let answer = answer.split_whitespace().collect::<Vec<_>>().join(" ");
                *test = Test::Worked {
                    took: since.elapsed(),
                    answer: answer.chars().take(80).collect::<String>().into(),
                };
            }
            ChatEvent::Error(error) => {
                *test = Test::Failed(Failure::of(&error, Some(id), name));
            }
            _ => return true,
        }
        cx.notify();
        false
    }

    fn add(&mut self, backend: BackendConfig, window: &mut Window, cx: &mut Context<Self>) {
        let (stem, name) = match backend {
            BackendConfig::Command(_) => ("command", "New command"),
            _ => ("endpoint", "New endpoint"),
        };
        let settings: AiSettings = Services::global(cx).settings.get();
        let mut id = stem.to_owned();
        let mut number = 1;
        while settings.provider(&id).is_some() {
            number += 1;
            id = format!("{stem}-{number}");
        }
        let config = ProviderConfig::new(id.clone(), name, backend);
        self.hub
            .read(cx)
            .change_settings(|settings| settings.providers.push(config));
        self.open(&id, window, cx);
        self.hub
            .update(cx, |hub, cx| hub.go(Place::Providers(Some(id)), cx));
        if let Some(entry) = self.form.as_ref().and_then(|form| form.entries.first()) {
            entry.input.update(cx, |input, cx| {
                input.focus(window, cx);
                input.select_all(window, cx);
            });
        }
    }

    fn remove(&mut self, provider: &ProviderInfo, window: &mut Window, cx: &mut Context<Self>) {
        let (view, id) = (cx.weak_entity(), provider.id().to_owned());
        let text = format!(
            "\u{201c}{}\u{201d} and its key will be removed. Chats stay.",
            provider.title()
        );
        confirm(
            "Remove this provider?",
            text,
            "Remove provider",
            window,
            cx,
            move |window, cx| {
                let _ = view.update(cx, |this, cx| {
                    // The button that had the focus goes away with the form.
                    let focus = this.focus.clone();
                    window.defer(cx, move |window, cx| focus.focus(window, cx));
                    this.remove_key(cx);
                    this.form = None;
                    this.hub.read(cx).change_settings(|settings| {
                        settings.providers.retain(|config| config.id != id);
                        if settings.default_provider == id {
                            settings.default_provider.clear();
                            settings.default_model.clear();
                        }
                    });
                    this.hub
                        .update(cx, |hub, cx| hub.go(Place::Providers(None), cx));
                });
            },
        );
    }

    /// A setting: what it is on the left, and its control on the right or, where there is no room,
    /// below.
    fn row(
        &self,
        title: impl Into<SharedString>,
        description: impl Into<SharedString>,
        error: Option<SharedString>,
        control: impl IntoElement,
        cx: &App,
    ) -> Div {
        let text = label_block(title, description, error, cx);
        div().flex().px(u(ROW_INSET)).py(u(8.0)).map(|this| {
            if self.narrow {
                this.flex_col()
                    .gap(u(8.0))
                    .child(text)
                    .child(div().w_full().flex().child(control))
            } else {
                this.items_center()
                    .gap(u(24.0))
                    .child(text.flex_1().min_w_0())
                    .child(div().flex_none().child(control))
            }
        })
    }

    /// The place for a text field in a [`Self::row`].
    fn wide(&self) -> Div {
        if self.narrow {
            div().w_full()
        } else {
            div().w(u(CONTROL))
        }
    }

    // The defaults.

    fn toggle_picker(&mut self, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        if self.picker.as_ref().is_some_and(|(open, _)| *open == kind) {
            self.close_picker(window, cx);
            return;
        }
        let settings: AiSettings = Services::global(cx).settings.get();
        let default = self.hub.read(cx).default_provider().map(str::to_owned);
        let (label, hint, current) = match kind {
            Kind::Provider => {
                self.hub.update(cx, |hub, cx| hub.check_servers(cx));
                (
                    "Default provider",
                    "Search providers",
                    settings.default_provider,
                )
            }
            Kind::Model => {
                if let Some(id) = default {
                    self.hub.update(cx, |hub, cx| hub.load_models(&id, cx));
                }
                (
                    "Default model",
                    "Search or type a model",
                    settings.default_model,
                )
            }
        };
        let picker = cx.new(|cx| {
            let free = kind == Kind::Model;
            Picker::new(
                label,
                hint,
                Vec::new(),
                Some(current.into()),
                free,
                window,
                cx,
            )
        });
        self.refresh_picker(kind, &picker, cx);
        cx.subscribe_in(&picker, window, move |this, _, event, window, cx| {
            if let PickerEvent::Picked(id) = event {
                let id = id.to_string();
                this.hub.read(cx).change_settings(|settings| match kind {
                    Kind::Provider => {
                        if settings.default_provider != id {
                            settings.default_provider = id;
                            // It belonged to the other provider.
                            settings.default_model.clear();
                        }
                    }
                    Kind::Model => settings.default_model = id,
                });
            }
            this.close_picker(window, cx);
        })
        .detach();
        self.picker = Some((kind, picker));
        cx.notify();
    }

    fn opener(&self, kind: Kind) -> &Opener {
        match kind {
            Kind::Provider => &self.provider_button,
            Kind::Model => &self.model_button,
        }
    }

    fn close_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((kind, picker)) = self.picker.take() else {
            return;
        };
        // A click on another control has moved the keyboard there already.
        if picker.read(cx).is_focused(window, cx) || window.focused(cx).is_none() {
            self.opener(kind).focus.focus(window, cx);
        }
        cx.notify();
    }

    fn refresh_picker(&self, kind: Kind, picker: &Entity<Picker>, cx: &mut App) {
        let hub = self.hub.read(cx);
        let (choices, note, busy) = match kind {
            Kind::Provider => {
                let mut choices = vec![Choice {
                    id: SharedString::default(),
                    title: "Automatic".into(),
                    detail: "The first one that is ready".into(),
                    icon: Some("wand-sparkles"),
                    dim: false,
                }];
                choices.extend(choose::providers(hub));
                (choices, None, false)
            }
            Kind::Model => choose::models(hub, hub.default_provider().unwrap_or_default()),
        };
        picker.update(cx, |picker, cx| picker.set_choices(choices, note, busy, cx));
    }

    fn default_button(
        &self,
        kind: Kind,
        label: SharedString,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let id = match kind {
            Kind::Provider => "ai-default-provider",
            Kind::Model => "ai-default-model",
        };
        let open = self.picker.as_ref().filter(|(open, _)| *open == kind);
        let opener = self.opener(kind);
        let bounds = opener.bounds.clone();
        let inside = open.map(|(_, picker)| picker.read(cx).opener());
        div()
            .on_prepaint(move |place, _, _| {
                bounds.set(place);
                if let Some(inside) = &inside {
                    inside.set(place);
                }
            })
            .child(
                labeled(id, label)
                    .dropdown_caret(true)
                    .track_focus(&opener.focus)
                    .text_color(tokens.text)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.toggle_picker(kind, window, cx);
                    })),
            )
            .when_some(open, |this, (_, picker)| {
                this.child(beside(picker, opener.bounds.get(), self.narrow))
            })
    }

    fn defaults(&self, cx: &mut Context<Self>) -> AnyElement {
        let settings: AiSettings = Services::global(cx).settings.get();
        let hub = self.hub.read(cx);
        let title_of = |id: &str| {
            hub.provider(id)
                .map_or_else(|| id.to_owned().into(), ProviderInfo::title)
        };
        let provider = match (settings.default_provider.trim(), hub.default_provider()) {
            ("", Some(id)) => format!("Automatic: {}", title_of(id)).into(),
            ("", None) => "Automatic".into(),
            (id, _) => title_of(id),
        };
        let model = match settings.default_model.trim() {
            "" => {
                let own = hub
                    .default_provider()
                    .map(|id| hub.default_model(id))
                    .filter(|model| !model.is_empty());
                own.unwrap_or_else(|| "Provider's default".into())
            }
            model => model.to_owned().into(),
        };
        let provider = self.default_button(Kind::Provider, provider, cx);
        let model = self.default_button(Kind::Model, model, cx);
        div()
            .child(SectionHeader::new("Defaults"))
            .child(self.row(
                "Default provider",
                "Answers new chats and questions from the palette.",
                None,
                provider,
                cx,
            ))
            .child(line(cx))
            .child(self.row(
                "Default model",
                "For the default provider only.",
                None,
                model,
                cx,
            ))
            .child(line(cx))
            .child(
                div()
                    .px(u(ROW_INSET))
                    .py(u(8.0))
                    .flex()
                    .flex_col()
                    .gap(u(8.0))
                    .child(label_block(
                        "Instructions",
                        "Sent with every question, before the chat.",
                        None,
                        cx,
                    ))
                    .child(
                        Textarea::new(&self.prompt)
                            .aria_label("Instructions")
                            .accessibility_id("ai-instructions")
                            .text_size(u(text::BODY)),
                    ),
            )
            .children(self.controls.iter().map(|(title, text, control)| {
                let error = control.read(cx).error();
                div().child(line(cx)).child(self.row(
                    title.clone(),
                    text.clone(),
                    error,
                    control.clone(),
                    cx,
                ))
            }))
            .into_any_element()
    }

    // The list.

    fn group(&self, provider: &ProviderInfo) -> Group {
        match &self.form {
            Some(form) if form.id == provider.id() => form.group,
            _ => Group::of(provider),
        }
    }

    fn add_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let view = cx.weak_entity();
        let item = move |label: &'static str, backend: BackendConfig| {
            let view = view.clone();
            menu_item(label, None, false).on_click(move |_, window, cx| {
                let (view, backend) = (view.clone(), backend.clone());
                // After the menu has given the keyboard back.
                window.defer(cx, move |window, cx| {
                    let _ = view.update(cx, |this, cx| this.add(backend, window, cx));
                });
            })
        };
        let color = cx.tokens().text_secondary;
        div()
            .flex_none()
            .pb(u(4.0))
            .pr(u(ROW_INSET))
            .child(
                labeled("add-provider", "Add provider")
                    .icon(icon("plus", 14.0, color))
                    .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                        let server = BackendConfig::OpenAi(OpenAiConfig {
                            base_url: String::new(),
                            requires_key: false,
                            ..OpenAiConfig::default()
                        });
                        let tool = BackendConfig::Command(CommandConfig::default());
                        menu.item(item("OpenAI-compatible server\u{2026}", server))
                            .item(item("Command line tool\u{2026}", tool))
                    }),
            )
            .into_any_element()
    }

    fn provider_row(&self, provider: &ProviderInfo, cx: &mut Context<Self>) -> AnyElement {
        let id = provider.id().to_owned();
        let open = self.form.as_ref().is_some_and(|form| form.id == id);
        let tokens = cx.tokens();
        let (hovered, pressed, ring) = (tokens.hovered, tokens.pressed, tokens.accent);
        let is_default = self.hub.read(cx).default_provider() == Some(provider.id());
        let quiet = matches!(self.group(provider), Group::NotInstalled | Group::Off);
        let form = open.then(|| self.form_rows(provider, cx));
        let of = id.clone();
        let tokens = cx.tokens();
        div()
            .child(
                div()
                    .id(SharedString::from(format!("provider-{id}")))
                    .role(Role::Button)
                    .aria_label(format!("{}, {}", provider.title(), provider.status()))
                    .aria_expanded(open)
                    .test_support()
                    .w_full()
                    .h(u(32.0))
                    .flex()
                    .items_center()
                    .gap(u(12.0))
                    .px(u(ROW_INSET))
                    .rounded(px(radius::CONTROL))
                    .border_1()
                    .border_color(ring.opacity(0.0))
                    .tab_index(0)
                    .hover(|style| style.bg(hovered))
                    .active(|style| style.bg(pressed))
                    .focus_visible(|style| style.border_color(ring))
                    .child(icon(provider.icon(), 16.0, tokens.text_secondary))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(u(12.0))
                            .when(quiet, |this| this.text_color(tokens.text_secondary))
                            .child(div().min_w_0().truncate().child(provider.title()))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(tokens.text_tertiary)
                                    .child(provider.status()),
                            ),
                    )
                    .when(is_default, |this| {
                        this.child(
                            div()
                                .flex_none()
                                .text_size(u(text::SMALL))
                                .text_color(tokens.accent_text)
                                .child("Default"),
                        )
                    })
                    .child(icon(
                        if open {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                        14.0,
                        tokens.text_tertiary,
                    ))
                    .on_click(cx.listener({
                        let id = id.clone();
                        move |this, _, window, cx| {
                            if this.form.as_ref().is_some_and(|form| form.id == id) {
                                this.close(cx);
                            } else {
                                this.open(&id, window, cx);
                                let place = Place::Providers(Some(id.clone()));
                                this.hub.update(cx, |hub, cx| hub.go(place, cx));
                            }
                        }
                    }))
                    // What it needs is not opened: the rows would move.
                    .entry_menu_of(
                        cx.weak_entity(),
                        None,
                        |_, _, _| {},
                        move |this, menu, _, cx| provider_menu(menu, this, &of, cx),
                    ),
            )
            .children(form)
            .into_any_element()
    }

    fn form_rows(&self, provider: &ProviderInfo, cx: &mut Context<Self>) -> AnyElement {
        let Some(form) = &self.form else {
            return Empty.into_any_element();
        };
        let id = provider.id().to_owned();
        let mut rows: Vec<AnyElement> = Vec::new();
        match &provider.state {
            // The row for the key says it, and the status says which field is empty.
            State::Missing {
                lack: Lack::Key(_) | Lack::Field | Lack::Permission,
                ..
            } => {}
            State::Missing { failure, .. } => rows.push(self.notice(failure, cx)),
            State::Server {
                address,
                running: Some(false),
            } => rows.push(self.server_notice(address, cx)),
            State::Server { .. } | State::Ready(_) | State::Off => {}
        }
        for entry in &form.entries {
            let field = entry.field;
            let needs_model = matches!(
                &provider.config.backend,
                BackendConfig::Anthropic(_)
                    | BackendConfig::OpenAi(OpenAiConfig {
                        requires_key: true,
                        ..
                    })
            );
            let hint = match field {
                Field::Model if needs_model => "The one that answers unless another is chosen.",
                Field::Model if matches!(provider.config.backend, BackendConfig::OpenAi(_)) => {
                    "Leave empty to use the server's default."
                }
                _ => field.hint(),
            };
            let input = Input::new(&entry.input)
                .id(SharedString::from(format!("field-{}", field.label())))
                .aria_label(field.label())
                .small()
                .text_size(u(text::BODY));
            rows.push(
                self.row(
                    field.label(),
                    hint,
                    entry.error.clone(),
                    self.wide().child(input),
                    cx,
                )
                .into_any_element(),
            );
        }
        match &provider.config.backend {
            BackendConfig::Anthropic(_) | BackendConfig::OpenAi(_) => {
                rows.push(self.key_row(form, provider, cx));
                rows.extend(self.unencrypted_row(id, &provider.config.backend, cx));
            }
            BackendConfig::Harness(own) => rows.extend(self.permissions_row(id, own, cx)),
            BackendConfig::Command(own) => {
                let formats = [
                    OutputFormat::Text,
                    OutputFormat::Claude,
                    OutputFormat::Codex,
                    OutputFormat::Gemini,
                    OutputFormat::OpenCode,
                    OutputFormat::Pi,
                ];
                let chosen = own.format;
                let hub = self.hub.clone();
                let corner = if self.narrow {
                    Anchor::TopLeft
                } else {
                    Anchor::TopRight
                };
                let name = format_name(chosen);
                let control = labeled("output-format", name)
                    .accessibility_label(format!("Output: {name}"))
                    .dropdown_caret(true)
                    .dropdown_menu_with_anchor(corner, move |menu, _, _| {
                        formats.iter().fold(menu, |menu, format| {
                            let (hub, id, format) = (hub.clone(), id.clone(), *format);
                            let item = menu_item(format_name(format), None, false)
                                .checked(format == chosen)
                                .on_click(move |_, _, cx| {
                                    hub.read(cx).change_provider(&id, |config| {
                                        if let BackendConfig::Command(own) = &mut config.backend {
                                            own.format = format;
                                        }
                                    });
                                });
                            menu.item(item)
                        })
                    });
                rows.push(
                    self.row(
                        "Output",
                        "Plain text, or the JSON lines of one of these tools.",
                        None,
                        control,
                        cx,
                    )
                    .into_any_element(),
                );
            }
            BackendConfig::Unreadable(_) => {}
        }
        if !matches!(provider.config.backend, BackendConfig::Unreadable(_)) {
            let (hub, id) = (self.hub.clone(), provider.id().to_owned());
            let control = Switch::new("offer-provider")
                .checked(provider.config.enabled)
                .accessibility_label(format!("Show {} in provider lists", provider.title()))
                .on_click(move |on: &bool, _, cx| {
                    let on = *on;
                    hub.read(cx)
                        .change_provider(&id, |config| config.enabled = on);
                });
            rows.push(self.row(OFFERED, "", None, control, cx).into_any_element());
        }
        rows.push(self.test_row(form, provider, cx));
        // A quiet line around each row, and nothing around all of them.
        div()
            .child(line(cx))
            .children(rows.into_iter().map(|row| div().child(row).child(line(cx))))
            .into_any_element()
    }

    /// What the tool may do. Offers only what it can really be held to, and says so where that is
    /// less than usual.
    fn permissions_row(
        &self,
        id: String,
        own: &HarnessConfig,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let levels = own.harness.access_levels();
        if levels == [ToolAccess::None] {
            // It has no tools.
            return None;
        }
        let hub = self.hub.clone();
        let control = Segmented::new(
            "tool-access",
            "Permissions",
            levels
                .iter()
                .map(|level| access_name(*level).into())
                .collect(),
            levels.iter().position(|level| *level == own.tools),
        )
        .on_change(move |index, _, cx| {
            let Some(access) = levels.get(index).copied() else {
                return;
            };
            hub.read(cx).change_provider(&id, |config| {
                if let BackendConfig::Harness(own) = &mut config.backend {
                    own.tools = access;
                }
            });
        });
        let note = own.harness.access_note(own.tools);
        let (text, problem) = match own.harness.effective_access(own.tools) {
            Some(_) => (note, None),
            None => ("", Some(note.into())),
        };
        let row = self.row("Permissions", text, problem, control, cx);
        Some(row.into_any_element())
    }

    /// For an address where others on the network can read the key.
    fn unencrypted_row(
        &self,
        id: String,
        backend: &BackendConfig,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (address, allowed) = match backend {
            BackendConfig::Anthropic(own) => (&own.base_url, own.allow_unencrypted_key),
            BackendConfig::OpenAi(own) => (&own.base_url, own.allow_unencrypted_key),
            _ => return None,
        };
        if !deck_ai::sends_in_clear(address) {
            return None;
        }
        let hub = self.hub.clone();
        let control = Switch::new("allow-unencrypted")
            .checked(allowed)
            .accessibility_label("Send the key unencrypted")
            .on_click(move |on: &bool, _, cx| {
                let on = *on;
                hub.read(cx)
                    .change_provider(&id, |config| match &mut config.backend {
                        BackendConfig::Anthropic(own) => own.allow_unencrypted_key = on,
                        BackendConfig::OpenAi(own) => own.allow_unencrypted_key = on,
                        _ => {}
                    });
            });
        let text = "The address starts with http://, so others on the network can read the key and \
                    what you ask. While this is off, a key is not sent there.";
        let row = self.row("Send the key unencrypted", text, None, control, cx);
        Some(row.into_any_element())
    }

    fn server_notice(&self, address: &str, cx: &mut Context<Self>) -> AnyElement {
        let place = address.split_once("://").map_or(address, |(_, rest)| rest);
        let place = place.split('/').next().unwrap_or(place);
        let text = format!("Nothing answers at {place}. Start the server, then check again.");
        notice_row(text.into(), cx)
            .child(labeled("check-server", "Check again").on_click(cx.listener(
                |this, _, _, cx| {
                    this.hub.update(cx, |hub, cx| hub.check_servers(cx));
                },
            )))
            .into_any_element()
    }

    fn notice(&self, failure: &Failure, cx: &mut Context<Self>) -> AnyElement {
        let command = failure.fixes.iter().find_map(|fix| match fix {
            Fix::Copy(command) => Some(command.clone()),
            _ => None,
        });
        let missing_program = command.is_some() || failure.title.contains("not installed");
        notice_row(failure.text.clone(), cx)
            .when_some(command, |this, command| {
                this.child(
                    labeled("copy-install", "Copy command").on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(command.clone()));
                    }),
                )
            })
            .when(missing_program, |this| {
                this.child(
                    labeled("look-again", "Look again")
                        .on_click(|_, _, cx| Services::global(cx).ai.find_harnesses()),
                )
            })
            .into_any_element()
    }

    fn key_row(&self, form: &Form, provider: &ProviderInfo, cx: &mut Context<Self>) -> AnyElement {
        let from_environment = match &provider.state {
            State::Ready(detail) if detail.starts_with("Key from") => Some(detail.clone()),
            _ => None,
        };
        let hint: SharedString = match (&from_environment, provider.has_key) {
            (Some(detail), _) => format!("{detail}, which goes before a key saved here.").into(),
            (None, true) => "A key is saved. It is not shown again.".into(),
            (None, false) => match &provider.state {
                State::Missing {
                    lack: Lack::Key(variable),
                    ..
                } if !variable.is_empty() => format!(
                    "Stored in a file only you can read. {variable} works, too, if it is set \
                     before the application starts."
                )
                .into(),
                _ => "Stored in a file only you can read.".into(),
            },
        };
        let control = if provider.has_key && !form.replacing {
            div()
                .flex()
                .gap(u(8.0))
                .child(
                    labeled("replace-key", REPLACE_KEY)
                        .on_click(cx.listener(|this, _, window, cx| this.replace_key(window, cx))),
                )
                .child(labeled("remove-key", REMOVE_KEY).on_click(cx.listener({
                    let name = provider.title();
                    move |this, _, window, cx| this.ask_to_remove_key(&name, window, cx)
                })))
        } else {
            let empty = form.key.read(cx).value().trim().is_empty();
            self.wide()
                .flex()
                .gap(u(8.0))
                .child(
                    div().flex_1().min_w_0().child(
                        Input::new(&form.key)
                            .id("field-key")
                            .aria_label("API key")
                            .small()
                            .text_size(u(text::BODY)),
                    ),
                )
                .child(
                    labeled("save-key", "Save key")
                        .disabled(empty)
                        .on_click(cx.listener(|this, _, window, cx| this.save_key(window, cx))),
                )
        };
        div()
            .child(self.row("API key", hint, form.key_error.clone(), control, cx))
            .children(self.new_default(form, provider, cx))
            .into_any_element()
    }

    /// Says that the key made this the provider that answers, which nobody asked for.
    fn new_default(
        &self,
        form: &Form,
        provider: &ProviderInfo,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let hub = self.hub.read(cx);
        let before = form.default_before.clone()?;
        let name = hub.provider(&before)?.title();
        if hub.default_provider() != Some(provider.id()) {
            return None;
        }
        let text = format!("New chats now use {}.", provider.title());
        let keep = labeled("keep-default", format!("Keep {name}")).on_click(cx.listener(
            move |this, _, _, cx| {
                let before = before.clone();
                this.hub.read(cx).change_settings(|settings| {
                    settings.default_provider = before;
                });
                if let Some(form) = &mut this.form {
                    form.default_before = None;
                }
                cx.notify();
            },
        ));
        Some(notice_row(text.into(), cx).child(keep).into_any_element())
    }

    fn test_row(&self, form: &Form, provider: &ProviderInfo, cx: &mut Context<Self>) -> AnyElement {
        let tokens = cx.tokens();
        let running = matches!(form.test, Some(Test::Running { .. }));
        let result = match &form.test {
            None => None,
            Some(Test::Running { .. }) => Some(
                div()
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .text_color(tokens.text_secondary)
                    .child(Spinner::new().xsmall().color(tokens.text_tertiary))
                    .child("Waiting for the answer")
                    .into_any_element(),
            ),
            Some(Test::Worked { answer, took }) => {
                let seconds = took.as_secs_f32();
                let text = if answer.is_empty() {
                    format!("It answered in {seconds:.1} s, without any text.")
                } else {
                    format!("It answered in {seconds:.1} s: {answer}")
                };
                Some(
                    div()
                        .id("test-worked")
                        .role(Role::Status)
                        .aria_label(text.clone())
                        .test_support()
                        .flex()
                        .items_center()
                        .gap(u(8.0))
                        .child(icon("check", 14.0, tokens.accent_text))
                        .child(div().min_w_0().child(text))
                        .into_any_element(),
                )
            }
            Some(Test::Failed(failure)) => Some(
                div()
                    .id("test-failed")
                    .role(Role::Alert)
                    .aria_label(format!("{}. {}", failure.title, failure.text))
                    .test_support()
                    .line_height(u(20.0))
                    .child(div().text_color(tokens.danger).child(failure.title.clone()))
                    .child(
                        div()
                            .text_color(tokens.text_secondary)
                            .child(failure.text.clone()),
                    )
                    .into_any_element(),
            ),
        };
        let removed = provider.clone();
        div()
            .px(u(ROW_INSET))
            .py(u(8.0))
            .flex()
            .flex_col()
            .gap(u(8.0))
            .children(result)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(u(8.0))
                    .child(if running {
                        labeled("stop-test", "Stop").on_click(cx.listener(|this, _, _, cx| {
                            if let Some(form) = &mut this.form {
                                form.test = None;
                            }
                            cx.notify();
                        }))
                    } else {
                        labeled("test-provider", TEST)
                            .tooltip("Asks one short question")
                            .disabled(!can_test(provider))
                            .on_click(cx.listener(|this, _, _, cx| this.test(cx)))
                    })
                    .when(is_custom(provider), |this| {
                        this.child(labeled("remove-provider", REMOVE).on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.remove(&removed, window, cx);
                            },
                        )))
                    }),
            )
            .into_any_element()
    }
}

const OFFERED: &str = "Show in provider lists";
const TEST: &str = "Test connection";
const REPLACE_KEY: &str = "Replace key";
const REMOVE_KEY: &str = "Remove key\u{2026}";
const REMOVE: &str = "Remove provider\u{2026}";

/// Whether the user added it, and can remove it.
fn is_custom(provider: &ProviderInfo) -> bool {
    let presets = ProviderConfig::presets();
    !presets.iter().any(|preset| preset.id == provider.id())
}

/// Whether there is something to try.
fn can_test(provider: &ProviderInfo) -> bool {
    !matches!(
        provider.state,
        State::Off
            | State::Missing {
                lack: Lack::Field,
                ..
            }
    )
}

/// What can be done with a provider, as in its form.
fn provider_menu(menu: PopupMenu, view: &Entity<ProvidersView>, id: &str, cx: &App) -> PopupMenu {
    let this = view.read(cx);
    let Some(provider) = this.hub.read(cx).provider(id).cloned() else {
        return menu;
    };
    let is_testing = (this.form.as_ref())
        .is_some_and(|form| form.id == id && matches!(form.test, Some(Test::Running { .. })));
    let menu = match &provider.config.backend {
        BackendConfig::Unreadable(_) => menu,
        _ => {
            let (of, is_on) = (id.to_owned(), provider.config.enabled);
            let item = PopupMenuItem::new(OFFERED).checked(is_on);
            menu.item(does(view, item, move |this, _, cx| {
                (this.hub.read(cx)).change_provider(&of, |config| config.enabled = !is_on);
            }))
        }
    };
    let of = id.to_owned();
    let test = PopupMenuItem::new(TEST).disabled(is_testing || !can_test(&provider));
    let menu = menu.item(does(view, test, move |this, window, cx| {
        // The answer is shown in the form.
        this.show_form(&of, window, cx);
        this.test(cx);
    }));
    let takes_key = matches!(
        provider.config.backend,
        BackendConfig::Anthropic(_) | BackendConfig::OpenAi(_)
    );
    let is_replacing = (this.form.as_ref()).is_some_and(|form| form.id == id && form.replacing);
    let menu = match takes_key && provider.has_key && !is_replacing {
        true => {
            let (replaced, removed, name) = (id.to_owned(), id.to_owned(), provider.title());
            let replace = PopupMenuItem::new(REPLACE_KEY);
            let remove = PopupMenuItem::new(REMOVE_KEY).danger();
            menu.separator()
                .item(does(view, replace, move |this, window, cx| {
                    this.show_form(&replaced, window, cx);
                    let view = cx.entity();
                    // The menu that is closing would take the keyboard from the field.
                    window.defer(cx, move |window, cx| {
                        view.update(cx, |this, cx| this.replace_key(window, cx));
                    });
                }))
                .item(does(view, remove, move |this, window, cx| {
                    // What went wrong is shown there.
                    this.show_form(&removed, window, cx);
                    this.ask_to_remove_key(&name, window, cx);
                }))
        }
        false => menu,
    };
    if !is_custom(&provider) {
        return menu;
    }
    let remove = PopupMenuItem::new(REMOVE).danger();
    menu.separator()
        .item(does(view, remove, move |this, window, cx| {
            this.remove(&provider, window, cx);
        }))
}

fn access_name(access: ToolAccess) -> &'static str {
    match access {
        ToolAccess::None => "No tools",
        ToolAccess::ReadOnly => "Read only",
        ToolAccess::Configured => "Tool's settings",
    }
}

fn format_name(format: OutputFormat) -> &'static str {
    match format {
        OutputFormat::Text => "Plain text",
        OutputFormat::Claude => "Claude Code",
        OutputFormat::Codex => "Codex",
        OutputFormat::Gemini => "Gemini",
        OutputFormat::OpenCode => "OpenCode",
        OutputFormat::Pi => "Pi",
    }
}

fn line(cx: &App) -> Div {
    div().h(px(1.0)).mx(u(ROW_INSET)).bg(cx.tokens().separator)
}

/// A text about the state of the provider, with room for a button at its end.
fn notice_row(text: SharedString, cx: &App) -> impl ParentElement + IntoElement + use<> {
    div()
        .id("provider-notice")
        .role(Role::Status)
        .aria_label(text.clone())
        .test_support()
        .px(u(ROW_INSET))
        .py(u(8.0))
        .flex()
        .flex_wrap()
        .items_center()
        .gap(u(8.0))
        .line_height(u(20.0))
        .child(
            div()
                .flex_1()
                .min_w(u(200.0))
                .text_color(cx.tokens().text_secondary)
                .child(text),
        )
}

/// A title with a line about it, or what is wrong.
fn label_block(
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    error: Option<SharedString>,
    cx: &App,
) -> Div {
    let tokens = cx.tokens();
    let description = description.into();
    div()
        .line_height(u(20.0))
        .child(title.into())
        .when(!description.is_empty(), |this| {
            this.child(div().text_color(tokens.text_secondary).child(description))
        })
        .when_some(error, |this, error| {
            this.child(
                div()
                    .id("error")
                    .role(Role::Alert)
                    .aria_label(error.clone())
                    .test_support()
                    .text_color(tokens.danger)
                    .child(error),
            )
        })
}

impl Render for ProvidersView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.narrow = page_width(window) < NARROW_BELOW;
        let hub = self.hub.read(cx);
        let content = if let Some((problem, fix)) = hub.problem() {
            super::unavailable(problem, fix)
        } else {
            let providers = hub.providers().to_vec();
            let mut rows = vec![self.defaults(cx)];
            let mut add = Some(self.add_button(cx));
            for group in Group::ALL {
                let mut members = providers
                    .iter()
                    .filter(|provider| self.group(provider) == group)
                    .peekable();
                if members.peek().is_none() {
                    continue;
                }
                rows.push(
                    div()
                        .pt(u(8.0))
                        .flex()
                        .items_end()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(SectionHeader::new(group.title())),
                        )
                        .children(add.take())
                        .into_any_element(),
                );
                let members: Vec<&ProviderInfo> = members.collect();
                for provider in members {
                    if self.scroll_to.as_deref() == Some(provider.id()) {
                        self.scroll.scroll_to_top_of_item(rows.len());
                        self.scroll_to = None;
                    }
                    rows.push(self.provider_row(provider, cx));
                }
            }
            if let Some(add) = add {
                // All of them were removed from the settings by hand.
                rows.push(div().pt(u(16.0)).flex().child(add).into_any_element());
            }
            div()
                .size_full()
                .relative()
                .child(
                    div()
                        .id("ai-providers")
                        .test_support()
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&self.scroll)
                        .px(u(8.0))
                        .pb(u(16.0))
                        .flex()
                        .flex_col()
                        // On the line of the title, as the settings are.
                        .items_start()
                        .children(
                            rows.into_iter()
                                .map(|row| div().w_full().max_w(u(760.0)).flex_none().child(row)),
                        ),
                )
                .vertical_scrollbar(&self.scroll)
                .into_any_element()
        };
        div()
            .id("ai-providers-view")
            .key_context("AiProviders")
            .track_focus(&self.focus)
            .size_full()
            .text_size(u(text::BODY))
            .text_color(cx.tokens().text)
            .child(content)
    }
}

#[cfg(test)]
mod tests {
    use super::{BackendConfig, Field, ProviderConfig, check_address};

    #[test]
    fn a_new_address_needs_a_new_permission() {
        let mut config = ProviderConfig::presets()
            .into_iter()
            .find(|preset| preset.id == "openai")
            .unwrap();
        let allowed = |config: &mut ProviderConfig| match &mut config.backend {
            BackendConfig::OpenAi(own) => std::mem::replace(&mut own.allow_unencrypted_key, true),
            _ => panic!("another backend"),
        };
        allowed(&mut config);
        let url = Field::Address.read(&config);
        Field::Address.write(&url, &mut config).unwrap();
        assert!(allowed(&mut config), "nothing changed");
        Field::Address
            .write("http://10.0.0.2/v1", &mut config)
            .unwrap();
        assert!(!allowed(&mut config));
    }

    #[test]
    fn a_question_is_not_put_into_a_script() {
        let command = BackendConfig::Command(deck_ai::CommandConfig::default());
        let mut config = ProviderConfig::new("c", "", command);
        let error = Field::Command
            .write("sh -c 'llm {prompt}'", &mut config)
            .unwrap_err();
        assert!(error.contains("shell command"), "{error}");
        assert_eq!(Field::Command.read(&config), "");
        // A backslash is an ordinary character here, as it is when the command runs.
        Field::Command.write(r"C:\llm.exe a\", &mut config).unwrap();
        assert_eq!(Field::Command.read(&config), r"C:\llm.exe a\");
    }

    #[test]
    fn addresses_are_checked() {
        assert!(check_address("https://example.com/v1").is_ok());
        assert!(check_address("http://localhost:11434/v1").is_ok());
        for wrong in ["", "example.com", "https://", "ftp://a", "http://a b"] {
            assert!(check_address(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_field_writes_what_it_reads() {
        let mut config = ProviderConfig::presets()
            .into_iter()
            .find(|preset| preset.id == "claude")
            .unwrap();
        Field::Arguments
            .write("--effort 'very low'", &mut config)
            .unwrap();
        let BackendConfig::Harness(own) = &config.backend else {
            panic!("{config:?}");
        };
        assert_eq!(own.extra_args, ["--effort", "very low"]);
        assert_eq!(Field::Arguments.read(&config), "--effort 'very low'");
        assert!(Field::Arguments.write("'", &mut config).is_err());
        assert!(Field::Name.write(" ", &mut config).is_err());
    }
}
