//! The languages to read, in the order of their importance, and how to get what is missing: with a command
//! that the user runs, or as a download, which starts only after a question.

use crate::pages::shortcuts::Advice;
use crate::services::{Download, Services, names_of, sentence};
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::picker::{Choice, Picker, PickerEvent, picker_button};
use crate::ui::{
    EntryMenu as _, EntryMenus as _, ICON_GAP, ListRow, Named as _, ROW_INSET, SectionHeader, does,
    icon, keyed_danger, keyed_item,
};
use crate::{bridge, builtin_keys};
use deck_vision::language::{Language, Tag, suggestions};
use deck_vision::ocr::{self, Engine, EngineStatus, LanguageState, OcrError};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

actions!(
    scan,
    [
        /// Selects the language above.
        PreviousLanguage,
        /// Selects the language below.
        NextLanguage,
        /// Moves the language up.
        MoveUp,
        /// Moves the language down.
        MoveDown,
        /// Removes the language.
        Remove,
    ]
);

const CONTEXT: &str = "ScanLanguages";
/// Reading gets slower with each.
const MANY: usize = 4;

pub(super) fn bind_keys(cx: &mut App) {
    let context = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("up", PreviousLanguage, context),
        KeyBinding::new("down", NextLanguage, context),
        builtin_keys::MOVE_LANGUAGE_UP.bind(MoveUp, context, cx),
        builtin_keys::MOVE_LANGUAGE_DOWN.bind(MoveDown, context, cx),
        builtin_keys::REMOVE_LANGUAGE.bind(Remove, context, cx),
    ]);
}

/// Something to do with a language.
type Act = fn(&mut LanguageList, &Tag, &mut Context<LanguageList>);

/// What is known about the engine.
#[derive(Clone)]
enum Known {
    /// It was not asked yet.
    Nothing,
    Status(EngineStatus),
    /// It cannot be used: why, and whether it is only that it is not installed.
    Problem {
        reason: SharedString,
        is_missing: bool,
    },
}

/// The list; see the module.
pub struct LanguageList {
    chosen: Vec<Tag>,
    suggested: Vec<Tag>,
    known: Known,
    asking: Option<Task<()>>,
    picker: Option<Entity<Picker>>,
    /// The languages in which the user wanted to read a text and could not. Empty once they have changed
    /// the list, as that counts then.
    asked: Option<Vec<Tag>>,
    /// What the user is asked to download, and how large all of it is.
    offer: Option<(Vec<Tag>, u64)>,
    downloads: Vec<Download>,
    selected: usize,
    focus: FocusHandle,
    /// Where the selected language is, for its menu.
    current: FocusHandle,
}

impl LanguageList {
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        let scan = Services::global(cx).scan.clone();
        bridge::deliver(scan.download_changes(), cx, |this: &mut Self, _, cx| {
            let before = std::mem::take(&mut this.downloads);
            this.downloads = Services::global(cx).scan.downloads();
            // One that is gone may be there now.
            if before.len() != this.downloads.len() {
                this.check(cx);
            }
            cx.notify();
        })
        .detach();
        Self {
            offer: None,
            downloads: scan.downloads(),
            chosen: Services::global(cx).scan.languages(),
            suggested: suggestions(),
            known: Known::Nothing,
            asking: None,
            picker: None,
            asked: None,
            selected: 0,
            focus: cx.focus_handle().tab_index(0).tab_stop(true),
            current: cx.focus_handle(),
        }
    }

    /// Suggests these, in place of the languages that this system is set to.
    pub fn suggest(&mut self, languages: Vec<Tag>, cx: &mut Context<Self>) {
        self.suggested = languages;
        cx.notify();
    }

    /// Whether what the engine can read is known.
    pub fn is_checked(&self) -> bool {
        !matches!(self.known, Known::Nothing)
    }

    /// The languages in their order.
    pub fn chosen(&self) -> &[Tag] {
        &self.chosen
    }

    /// Follows the settings.
    pub(super) fn reload(&mut self, cx: &mut Context<Self>) {
        let chosen = Services::global(cx).scan.languages();
        if chosen != self.chosen {
            self.chosen = chosen;
            self.offer = None;
            self.forget_asked();
            self.selected = self.selected.min(self.chosen.len().saturating_sub(1));
            cx.notify();
        }
    }

    pub(super) fn set_asked(&mut self, asked: Option<Vec<Tag>>, cx: &mut Context<Self>) {
        self.asked = asked;
        cx.notify();
    }

    fn forget_asked(&mut self) {
        if let Some(asked) = &mut self.asked {
            asked.clear();
        }
    }

    /// Asks the engine what it can read, away from the main thread.
    pub fn check(&mut self, cx: &mut Context<Self>) {
        let scan = Services::global(cx).scan.clone();
        let status = cx.background_spawn(async move { scan.status() });
        self.asking = Some(cx.spawn(async move |this, cx| {
            let status = status.await;
            // Fails when the window was closed meanwhile.
            let _ = this.update(cx, |this, cx| {
                this.known = match status {
                    Ok(Ok(status)) => Known::Status(status),
                    Ok(Err(error)) => Known::Problem {
                        is_missing: matches!(error, OcrError::EngineMissing { .. }),
                        reason: sentence(&error.to_string()).into(),
                    },
                    // Another look follows once it has started.
                    Err(crate::services::ServiceError::Starting(_)) => Known::Nothing,
                    Err(error) => Known::Problem {
                        is_missing: false,
                        reason: sentence(&error.to_string()).into(),
                    },
                };
                cx.notify();
            });
        }));
    }

    fn set(&mut self, chosen: Vec<Tag>, cx: &mut Context<Self>) {
        Services::global(cx).scan.set_languages(&chosen);
        self.chosen = chosen;
        self.forget_asked();
        self.selected = self.selected.min(self.chosen.len().saturating_sub(1));
        cx.notify();
    }

    fn add(&mut self, tags: impl IntoIterator<Item = Tag>, cx: &mut Context<Self>) {
        let mut chosen = self.chosen.clone();
        for tag in tags {
            if !chosen.contains(&tag) {
                chosen.push(tag);
            }
        }
        self.set(chosen, cx);
    }

    fn remove(&mut self, tag: &Tag, cx: &mut Context<Self>) {
        let mut chosen = self.chosen.clone();
        chosen.retain(|other| other != tag);
        self.set(chosen, cx);
    }

    /// Moves a language by one place, if there is one.
    fn shift(&mut self, tag: &Tag, down: bool, cx: &mut Context<Self>) {
        let Some(from) = self.chosen.iter().position(|other| other == tag) else {
            return;
        };
        let to = match down {
            true => from + 1,
            false => from.wrapping_sub(1),
        };
        if to < self.chosen.len() {
            let mut chosen = self.chosen.clone();
            chosen.swap(from, to);
            self.selected = to;
            self.set(chosen, cx);
        }
    }

    fn step(&mut self, down: bool, cx: &mut Context<Self>) {
        let last = self.chosen.len().saturating_sub(1);
        self.selected = match down {
            true => (self.selected + 1).min(last),
            false => self.selected.saturating_sub(1),
        };
        cx.notify();
    }

    /// Whether Tesseract is there. Windows and macOS read some languages without it.
    fn has_tesseract(&self) -> bool {
        matches!(&self.known, Known::Status(status) if status.has(Engine::Tesseract))
    }

    /// Whether a text can be read without a choice.
    fn finds_languages(&self) -> bool {
        matches!(&self.known, Known::Status(status) if status.finds_languages)
    }

    fn state(&self, tag: &Tag) -> Option<LanguageState> {
        match &self.known {
            Known::Status(status) => Some(status.state(tag)),
            Known::Nothing | Known::Problem { .. } => None,
        }
    }

    /// Those of `tags` whose data has to be installed.
    fn missing(&self, tags: &[Tag]) -> Vec<Tag> {
        let is_missing = |tag: &&Tag| match &self.known {
            Known::Status(status) => status.state(tag) == LanguageState::Missing,
            Known::Problem { is_missing, .. } => *is_missing && tag.language().is_some(),
            Known::Nothing => false,
        };
        tags.iter().filter(is_missing).cloned().collect()
    }

    /// Opens the list of all languages, or closes it.
    fn open_picker(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        if !open {
            self.picker = None;
            return;
        }
        let rest = Language::all().iter().map(|it| (Tag::new(it.tag), it));
        let rest = rest.filter(|(tag, _)| !self.chosen.contains(tag));
        let (ready, others): (Vec<_>, Vec<_>) =
            rest.partition(|(tag, _)| self.state(tag) == Some(LanguageState::Ready));
        let choices = |list: Vec<(Tag, &'static Language)>, section: &'static str| {
            list.into_iter().map(move |(tag, language)| Choice {
                id: tag.as_str().to_owned(),
                title: language.name.into(),
                detail: match language.own_name == language.name {
                    true => SharedString::default(),
                    false => language.own_name.into(),
                },
                section: section.into(),
                ..Choice::default()
            })
        };
        let title = match ready.is_empty() {
            true => "",
            false => "Not installed",
        };
        let choices = (choices(ready, "Installed"))
            .chain(choices(others, title))
            .collect();
        let picker = cx.new(|cx| Picker::new("Search languages", choices, window, cx));
        cx.subscribe(&picker, |this, _, event, cx| {
            this.picker = None;
            if let PickerEvent::Chosen(id) = event {
                this.add([Tag::new(id)], cx);
            }
            cx.notify();
        })
        .detach();
        self.picker = Some(picker);
    }

    /// Those of `tags` that are missing and can be downloaded, and how large they are together. Without
    /// Tesseract itself they are of no use.
    fn offered(&self, tags: &[Tag], cx: &App) -> Option<(Vec<Tag>, u64)> {
        if !self.has_tesseract() {
            return None;
        }
        let scan = &Services::global(cx).scan;
        let is_idle = |tag: &Tag| !self.is_downloading(tag);
        let missing = self.missing(tags).into_iter().filter(is_idle);
        let (tags, sizes): (Vec<Tag>, Vec<u64>) = missing
            .filter_map(|tag| {
                let size = scan.download_size(&tag)?;
                Some((tag, size))
            })
            .unzip();
        (!tags.is_empty()).then(|| (tags, sizes.iter().sum()))
    }

    fn download_of(&self, tag: &Tag) -> Option<&Download> {
        self.downloads.iter().find(|it| it.language == *tag)
    }

    fn is_downloading(&self, tag: &Tag) -> bool {
        self.download_of(tag).is_some_and(Download::is_running)
    }

    /// Asks whether these may be downloaded.
    fn offer(&mut self, tags: &[Tag], cx: &mut Context<Self>) {
        self.offer = self.offered(tags, cx);
        cx.notify();
    }

    /// Downloads what the user was asked about.
    fn accept_offer(&mut self, cx: &mut Context<Self>) {
        let scan = Services::global(cx).scan.clone();
        for tag in self.offer.take().into_iter().flat_map(|(tags, _)| tags) {
            if let Err(error) = scan.download(&tag) {
                log::warn!("no language can be downloaded: {error}");
            }
        }
        cx.notify();
    }

    fn cancel_download(&mut self, tag: &Tag, cx: &mut Context<Self>) {
        Services::global(cx).scan.cancel_download(tag);
    }

    /// What gets the data of a language, or ends that. Its button and its menu both take it from here.
    fn way_to_get(&self, tag: &Tag, cx: &App) -> Option<(&'static str, Act)> {
        if self.is_downloading(tag) {
            return Some(("Cancel Download", Self::cancel_download));
        }
        self.offered(std::slice::from_ref(tag), cx)?;
        Some(("Download\u{2026}", |list, tag, cx| {
            list.offer(std::slice::from_ref(tag), cx);
        }))
    }

    /// The command that installs what is missing for one language.
    fn command_for(&self, tag: &Tag) -> Option<String> {
        let tag = std::slice::from_ref(tag);
        if self.missing(tag).is_empty() {
            return None;
        }
        ocr::advice(tag, self.has_tesseract()).command
    }

    fn menu(this: &Entity<Self>, tag: &Tag, menu: PopupMenu, cx: &App) -> PopupMenu {
        let list = this.read(cx);
        let place = list.chosen.iter().position(|other| other == tag);
        let last = list.chosen.len().saturating_sub(1);
        // The keys are for the one that is selected.
        let is_selected = place == Some(list.selected);
        let key = |key: &builtin_keys::BuiltinKey| key.shown(cx).filter(|_| is_selected);
        let act = |item: PopupMenuItem, act: Act| {
            let tag = tag.clone();
            does(this, item, move |list, _, cx| act(list, &tag, cx))
        };
        let up = keyed_item("Move Up", key(&builtin_keys::MOVE_LANGUAGE_UP));
        let down = keyed_item("Move Down", key(&builtin_keys::MOVE_LANGUAGE_DOWN));
        let remove = keyed_danger("Remove", key(&builtin_keys::REMOVE_LANGUAGE));
        let copy = list.command_for(tag).map(|command| {
            PopupMenuItem::new("Copy Install Command").on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(command.clone()));
            })
        });
        let get = list.way_to_get(tag, cx);
        let get = get.map(|(title, of)| act(PopupMenuItem::new(title), of));
        let menu = match (get, copy) {
            (None, None) => menu,
            (get, copy) => (get.into_iter().chain(copy))
                .fold(menu, PopupMenu::item)
                .separator(),
        };
        let menu = match place {
            Some(place) if place > 0 => {
                menu.item(act(up, |list, tag, cx| list.shift(tag, false, cx)))
            }
            _ => menu,
        };
        let menu = match place {
            Some(place) if place < last => {
                menu.item(act(down, |list, tag, cx| list.shift(tag, true, cx)))
            }
            _ => menu,
        };
        menu.item(act(remove, Self::remove))
    }

    fn render_row(
        &self,
        index: usize,
        tag: &Tag,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let is_selected = index == self.selected && self.focus.is_focused(window);
        let download = self.download_of(tag);
        let is_downloading = self.is_downloading(tag);
        let (state, name, color) = match self.state(tag) {
            _ if is_downloading => ("Downloading", "download", tokens.text_secondary),
            Some(LanguageState::Missing) if download.is_some() => {
                ("Not downloaded", "triangle-alert", tokens.warning)
            }
            Some(LanguageState::Ready) => ("Ready", "check", tokens.accent_text),
            Some(LanguageState::Missing) => ("Not installed", "triangle-alert", tokens.warning),
            Some(LanguageState::Unsupported) => ("Not supported", "triangle-alert", tokens.warning),
            None => ("", "languages", tokens.text_tertiary),
        };
        let own = tag.language().map(|language| language.own_name);
        let own = own.filter(|own| *own != tag.name()).unwrap_or_default();
        let (removed, on_right, of_menu) = (tag.clone(), index, tag.clone());
        let state = match download.filter(|_| is_downloading) {
            Some(download) => format!("{state} {}%", download.percent()),
            None => state.to_owned(),
        };
        let label = match state.as_str() {
            "" => tag.name().to_owned(),
            state => format!("{}: {state}", tag.name()),
        };
        let get = self.way_to_get(tag, cx);
        let get = get.map(|(title, act)| {
            let tag = tag.clone();
            Button::new(("get-language", index))
                .outline()
                .xsmall()
                .named(title)
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    act(this, &tag, cx);
                }))
        });
        let trailing = div()
            .flex()
            .items_center()
            .gap(u(8.0))
            .child(
                div()
                    .text_size(u(text::SMALL))
                    .text_color(tokens.text_secondary)
                    .child(state),
            )
            .children(get)
            .child(
                Button::new(("remove-language", index))
                    .ghost()
                    .xsmall()
                    .icon(icon("x", 12.0, tokens.text_secondary))
                    .accessibility_label(format!("Remove {}", tag.name()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.remove(&removed, cx);
                    })),
            );
        div()
            .id(("language-row", index))
            .test_support()
            .child(
                ListRow::new(("language", index), tag.name().to_owned())
                    .label(label)
                    .icon(name)
                    .icon_color(Some(color))
                    .subtitle(own)
                    .selected(is_selected)
                    .position(index, self.chosen.len())
                    .trailing(trailing)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select(index, window, cx);
                    })),
            )
            .entry_menu_of(
                cx.weak_entity(),
                (index == self.selected).then_some(&self.current),
                move |this, window, cx| this.select(on_right, window, cx),
                move |list, menu, _, cx| Self::menu(list, &of_menu, menu, cx),
            )
    }

    fn select(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = index;
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn act(&mut self, act: Act, cx: &mut Context<Self>) {
        if let Some(tag) = self.chosen.get(self.selected).cloned() {
            act(self, &tag, cx);
        }
    }

    /// What is missing before a text can be read, and how to get it.
    fn render_advice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        // What was asked for may differ from the settings, as a macro can say its own languages.
        let asked = self.asked.as_ref().filter(|asked| !asked.is_empty());
        let missing = self.missing(asked.unwrap_or(&self.chosen));
        let (title, more) = match &self.known {
            Known::Nothing => return None,
            Known::Problem {
                is_missing: true, ..
            } => {
                let title = "Reading text needs Tesseract, a free program. It is not installed.";
                (title.to_owned(), ocr::advice(&missing, false).to_string())
            }
            Known::Problem { reason, .. } => ("Text cannot be read".to_owned(), reason.to_string()),
            Known::Status(_) if !missing.is_empty() => {
                let title = format!("The data to read {} is not installed.", names_of(&missing));
                let advice = ocr::advice(&missing, self.has_tesseract());
                (title, advice.to_string())
            }
            Known::Status(_) if self.chosen.is_empty() && self.asked.is_some() => {
                let title = "Choose the languages to read first.";
                (title.to_owned(), String::new())
            }
            Known::Status(_) => return None,
        };
        let missing: Vec<Tag> = missing;
        let download = self.offered(&missing, cx).map(|_| {
            Button::new("download-missing")
                .outline()
                .small()
                .named("Download\u{2026}")
                .on_click(cx.listener(move |this, _, _, cx| this.offer(&missing, cx)))
        });
        let tokens = cx.tokens();
        Some(
            div()
                .id("scan-missing")
                .role(Role::Alert)
                .aria_label(title.clone())
                .test_support()
                .mx(u(ROW_INSET))
                .my(u(8.0))
                .p(u(12.0))
                .flex()
                .items_start()
                .gap(u(ICON_GAP))
                .rounded(px(radius::CONTROL))
                .border_1()
                .border_color(tokens.separator)
                .bg(tokens.raised)
                .line_height(u(20.0))
                .child(div().h(u(20.0)).flex().items_center().child(icon(
                    "triangle-alert",
                    16.0,
                    tokens.warning,
                )))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(title)
                        .when(!more.is_empty(), |this| {
                            this.child(Advice::new("scan-advice", &sentence(&more)))
                        }),
                )
                .children(download)
                .child(
                    Button::new("check-languages")
                        .outline()
                        .small()
                        .named("Check Again")
                        .on_click(cx.listener(|this, _, _, cx| this.check(cx))),
                )
                .into_any_element(),
        )
    }

    /// The question before a download.
    fn render_offer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (tags, size) = self.offer.as_ref()?;
        let words = format!(
            "Download {} ({}) from GitHub?",
            names_of(tags),
            megabytes(*size)
        );
        let about = "This is the data that the makers of Tesseract publish. GitHub sees which language \
                     you get, and nothing that you read.";
        let tokens = cx.tokens();
        Some(
            div()
                .id("scan-offer")
                .role(Role::Alert)
                .aria_label(words.clone())
                .test_support()
                .mx(u(ROW_INSET))
                .my(u(8.0))
                .p(u(12.0))
                .flex()
                .flex_wrap()
                .items_center()
                .gap(u(8.0))
                .rounded(px(radius::CONTROL))
                .border_1()
                .border_color(tokens.separator)
                .bg(tokens.raised)
                .line_height(u(20.0))
                .child(
                    div()
                        .flex_1()
                        .min_w(u(200.0))
                        .child(words)
                        .child(div().text_color(tokens.text_secondary).child(about)),
                )
                .child(
                    Button::new("accept-download")
                        .primary()
                        .small()
                        .named("Download")
                        .on_click(cx.listener(|this, _, _, cx| this.accept_offer(cx))),
                )
                .child(
                    Button::new("refuse-download")
                        .outline()
                        .small()
                        .named("Cancel")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.offer = None;
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }

    /// The downloads that failed. Each is there until it is tried again or put away.
    fn render_failures(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let failed = self.downloads.iter().enumerate();
        let failed = failed.filter_map(|(index, download)| {
            let error = download.error.as_ref()?;
            Some((index, download.language.clone(), error))
        });
        let warning = cx.tokens().warning;
        failed
            .map(|(index, tag, error)| {
                let why = sentence(&error.to_string());
                let words = format!("{} was not downloaded. {why}", tag.name());
                div()
                    .id(("scan-download-failed", index))
                    .role(Role::Alert)
                    .aria_label(words.clone())
                    .test_support()
                    .flex()
                    .items_center()
                    .gap(u(ICON_GAP))
                    .px(u(ROW_INSET))
                    .py(u(8.0))
                    .line_height(u(20.0))
                    .child(icon("triangle-alert", 16.0, warning))
                    .child(div().flex_1().min_w_0().child(words))
                    .child(
                        Button::new(("hide-failure", index))
                            .outline()
                            .small()
                            .named("OK")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.cancel_download(&tag, cx);
                            })),
                    )
                    .into_any_element()
            })
            .collect()
    }

    /// The languages of the system, to be taken with one click.
    fn render_suggestion(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.chosen.is_empty() || self.suggested.is_empty() {
            return None;
        }
        let words = format!("Your system is set to {}.", names_of(&self.suggested));
        Some(
            div()
                .id("scan-suggestion")
                .flex()
                .flex_wrap()
                .items_center()
                .gap(u(12.0))
                .px(u(ROW_INSET))
                .py(u(8.0))
                .child(div().text_color(cx.tokens().text_secondary).child(words))
                .child(
                    Button::new("take-suggestion")
                        .outline()
                        .small()
                        .named(match self.suggested.len() {
                            1 => "Use It",
                            _ => "Use Them",
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.add(this.suggested.clone(), cx);
                        })),
                )
                .into_any_element(),
        )
    }

    /// What there is to say below the list.
    fn about(&self) -> String {
        let mut about = match &self.known {
            Known::Status(status) => {
                format!("Read with {}, on this computer.", status.engine_names())
            }
            Known::Nothing => "Looking for what is installed\u{2026}".to_owned(),
            Known::Problem { .. } => String::new(),
        };
        if self.chosen.len() > MANY {
            about.push_str(" More languages make reading slower.");
        }
        about
    }
}

/// "3.8 MB".
fn megabytes(size: u64) -> String {
    // It is never less than that, and nobody needs more digits.
    format!("{:.1} MB", (size as f64 / 1e6).max(0.1))
}

impl Render for LanguageList {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows: Vec<_> = (self.chosen.iter().enumerate())
            .map(|(index, tag)| self.render_row(index, tag, window, cx))
            .collect();
        let is_empty = rows.is_empty();
        let advice = self.render_advice(cx);
        let suggestion = self.render_suggestion(cx);
        let offer = self.render_offer(cx);
        let failures = self.render_failures(cx);
        let about = self.about();
        let tokens = cx.tokens();
        let ring = tokens.accent;
        let list = cx.weak_entity();
        let add = picker_button(
            "all-languages",
            Button::new("add-language")
                .outline()
                .small()
                .icon(icon("plus", 14.0, tokens.text_secondary))
                .named("Add Language"),
            self.picker.clone(),
            move |open, window, cx| {
                // Fails when the page is gone.
                let _ = list.update(cx, |list, cx| list.open_picker(open, window, cx));
            },
            cx,
        );
        div()
            .flex_none()
            .pb(u(16.0))
            .child(SectionHeader::new("Languages of texts"))
            .children(advice)
            .children(offer)
            .children(failures)
            .when(is_empty, |this| {
                this.child(
                    div()
                        .px(u(ROW_INSET))
                        .py(u(8.0))
                        .text_color(tokens.text_secondary)
                        .child(match self.finds_languages() {
                            true => {
                                "None chosen. Texts are read in the language of your system, or in the \
                                 one that they seem to be in."
                            }
                            false => {
                                "None yet. A text is read only in the languages that you choose."
                            }
                        }),
                )
            })
            .children(suggestion)
            .when(!is_empty, |this| {
                this.child(
                    div()
                        .id("scan-language-list")
                        .role(Role::ListBox)
                        .aria_label("Languages to read")
                        .test_support()
                        .key_context(CONTEXT)
                        .track_focus(&self.focus)
                        .entry_menus(&self.current)
                        .on_action(cx.listener(|this, _: &PreviousLanguage, _, cx| {
                            this.step(false, cx);
                        }))
                        .on_action(cx.listener(|this, _: &NextLanguage, _, cx| this.step(true, cx)))
                        .on_action(cx.listener(|this, _: &MoveUp, _, cx| {
                            this.act(|list, tag, cx| list.shift(tag, false, cx), cx);
                        }))
                        .on_action(cx.listener(|this, _: &MoveDown, _, cx| {
                            this.act(|list, tag, cx| list.shift(tag, true, cx), cx);
                        }))
                        .on_action(cx.listener(|this, _: &Remove, _, cx| {
                            this.act(Self::remove, cx);
                        }))
                        .rounded(px(radius::CONTROL))
                        .border_1()
                        .border_color(ring.opacity(0.0))
                        .focus_visible(move |style| style.border_color(ring))
                        .children(rows),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(u(12.0))
                    .px(u(ROW_INSET))
                    .pt(u(8.0))
                    .child(add)
                    .child(
                        div()
                            .id("scan-engine")
                            .role(Role::Label)
                            .aria_label(about.clone())
                            .test_support()
                            .text_size(u(text::SMALL))
                            .text_color(tokens.text_tertiary)
                            .child(about),
                    ),
            )
    }
}
