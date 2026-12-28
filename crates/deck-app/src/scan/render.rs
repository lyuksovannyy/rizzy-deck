//! How the window with what was read looks.

use super::actions::{Act, Item};
use super::view::{
    CodesState, DeliverEdited, EDITOR_CONTEXT, Editor, EndEditing, FoundCodes, Question, ScanEvent,
    ScanView, TextState,
};
use super::{NO_CODE, NO_TEXT, facts, left_out};
use crate::builtin_keys::{self, Where};
use crate::pages;
use crate::services::{Delivery, line_count, names_of};
use crate::shell::Wanted;
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::picker::picker_button;
use crate::ui::{
    EmptyState, EntryMenu as _, EntryMenus as _, ICON_GAP, ListRow, Named as _, ROW_INSET, does,
    edge_fades, icon, key_button, keyed_item,
};
use deck_vision::codes::Code;
use deck_vision::payload::{Payload, visible};
use deck_vision::selection::Drawn;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::Textarea;
use gpui_kit::component::menu::{PopupMenu, ShowContextMenu};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

const HEADER_HEIGHT: f32 = 48.0;
const FOOTER_HEIGHT: f32 = 40.0;
const PADDING: f32 = 20.0;
const LIST_WIDTH: f32 = 224.0;
/// The picture above the list of codes.
const PICTURE: (f32, f32) = (208.0, 132.0);
/// The number of a code in the picture.
const MARK: f32 = 18.0;
const DOTS: &str = "\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}";

/// The actions as a menu.
fn menu(view: &Entity<ScanView>, menu: PopupMenu, cx: &App) -> PopupMenu {
    let items = view.read(cx).items(cx);
    items.into_iter().fold(menu, |menu, item| {
        let Item {
            act, title, key, ..
        } = item;
        let entry = keyed_item(title, key.and_then(|key| key.shown(cx)));
        let menu = match item.starts_group {
            true => menu.separator(),
            false => menu,
        };
        menu.item(does(view, entry, move |view, window, cx| {
            view.perform(act, window, cx);
        }))
    })
}

impl ScanView {
    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let (name, title, about) = match self.session.wanted {
            Wanted::Text => {
                let about = match &self.session.text {
                    TextState::Read { result, .. } => {
                        let parts = [names_of(&result.used), result.engine_names()];
                        let parts = parts.into_iter().filter(|part| !part.is_empty());
                        parts.collect::<Vec<_>>().join(" \u{b7} ")
                    }
                    _ => names_of(&self.session.languages),
                };
                ("scan-text", "Text".to_owned(), about)
            }
            Wanted::Code => match (self.session.codes(), self.session.code()) {
                ([_], Some(code)) => {
                    let about = code.format.name().to_owned();
                    ("scan-qr-code", facts::kind(code).to_owned(), about)
                }
                (codes @ [_, ..], _) => {
                    let title = format!("{} codes", codes.len());
                    ("scan-qr-code", title, String::new())
                }
                _ => ("scan-qr-code", "Code".to_owned(), String::new()),
            },
        };
        let view = cx.weak_entity();
        let again = (self.session.wanted == Wanted::Text && self.can_read_again()).then(|| {
            picker_button(
                "scan-languages",
                Button::new("read-again")
                    .outline()
                    .small()
                    .named("Read Again in\u{2026}"),
                self.picker.clone(),
                move |open, window, cx| {
                    // Fails when the window closes.
                    let _ = view.update(cx, |view, cx| view.open_picker(open, window, cx));
                },
                cx,
            )
        });
        div()
            .h(u(HEADER_HEIGHT))
            .flex_none()
            .flex()
            .items_center()
            .gap(u(ICON_GAP))
            .pl(u(PADDING))
            .pr(u(12.0))
            .child(icon(name, 16.0, tokens.text_secondary))
            .child(
                div()
                    .id("scan-title")
                    .role(Role::Heading)
                    .aria_label(title.clone())
                    .test_support()
                    .flex_none()
                    .font_weight(FontWeight::MEDIUM)
                    .child(title),
            )
            .child(
                div()
                    .id("scan-about")
                    .role(Role::Label)
                    .aria_label(about.clone())
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(tokens.text_secondary)
                    .child(about),
            )
            .children(again)
    }

    /// Something to know, with a button that helps.
    fn render_note(
        &self,
        id: &'static str,
        words: impl Into<SharedString>,
        is_warning: bool,
        button: Option<AnyElement>,
        cx: &App,
    ) -> AnyElement {
        let tokens = cx.tokens();
        let words = words.into();
        let (name, color) = match is_warning {
            true => ("triangle-alert", tokens.warning),
            false => ("info", tokens.text_secondary),
        };
        div()
            .id(id)
            .role(if is_warning {
                Role::Alert
            } else {
                Role::Status
            })
            .aria_label(words.clone())
            .test_support()
            .flex_none()
            .flex()
            .map(|this| match button {
                Some(_) => this.items_center(),
                None => this.items_start(),
            })
            .gap(u(ICON_GAP))
            .line_height(u(20.0))
            .child(
                div()
                    .h(u(20.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .child(icon(name, 16.0, color)),
            )
            .child(div().flex_1().min_w_0().child(words))
            .children(button)
            .into_any_element()
    }

    fn render_waiting(&self, words: &'static str, cx: &mut Context<Self>) -> AnyElement {
        let tokens = cx.tokens();
        div()
            .id("scan-waiting")
            .role(Role::Status)
            .aria_label(words)
            .test_support()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(u(16.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(u(ICON_GAP))
                    .text_color(tokens.text_secondary)
                    .child(Spinner::new().small().color(tokens.text_secondary))
                    .child(words),
            )
            .child(
                Button::new("cancel-scan")
                    .outline()
                    .small()
                    .named("Cancel")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ScanEvent::Dismiss))),
            )
            .into_any_element()
    }

    fn setup_button(&self, label: &'static str, cx: &mut Context<Self>) -> Button {
        Button::new("scan-setup")
            .outline()
            .small()
            .named(label)
            .on_click(cx.listener(|this, _, _, cx| {
                pages::scan::ask_for_languages(this.session.languages.clone(), cx);
                cx.emit(ScanEvent::Dismiss);
            }))
    }

    fn render_text(&self, cx: &mut Context<Self>) -> AnyElement {
        let result = match &self.session.text {
            TextState::Waiting => return self.render_waiting("Reading text\u{2026}", cx),
            TextState::Failed {
                reason,
                needs_setup,
            } => {
                let state =
                    EmptyState::new("circle-alert", "The text was not read", reason.clone());
                return match needs_setup {
                    true => state.action(self.setup_button("Set Up", cx)),
                    false => state,
                }
                .into_any_element();
            }
            TextState::Read { result, .. } => result,
        };
        let left_out = left_out(result);
        let mut notes = Vec::new();
        if !left_out.is_empty() {
            let button = self.setup_button("Set Up", cx).into_any_element();
            notes.push(self.render_note("scan-left-out", left_out, true, Some(button), cx));
        }
        let words = match self.session.codes() {
            [] => None,
            [code] => Some(format!("There is a {} in this area.", code.format.name())),
            codes => Some(format!("There are {} codes in this area.", codes.len())),
        };
        if let Some(words) = words {
            let show = Button::new("show-code")
                .outline()
                .small()
                .named("Show")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.perform(Act::ShowCode, window, cx);
                }));
            notes.push(self.render_note("scan-code", words, false, Some(show.into()), cx));
        }
        let has_notes = !notes.is_empty();
        let separator = cx.tokens().separator;
        let content = if self.shown.is_empty() {
            EmptyState::new("scan-text", "No text found", NO_TEXT).into_any_element()
        } else {
            self.render_shown(cx)
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .when(has_notes, |this| {
                this.child(
                    div()
                        .flex_none()
                        .flex()
                        .flex_col()
                        .gap(u(8.0))
                        .px(u(PADDING))
                        .py(u(8.0))
                        .border_b_1()
                        .border_color(separator)
                        .children(notes),
                )
            })
            .child(div().flex_1().min_h_0().child(content))
            .into_any_element()
    }

    /// The text itself, or the field to change it in.
    fn render_shown(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(Editor { field }) = &self.editor {
            return div()
                .id("scan-editor")
                .key_context(EDITOR_CONTEXT)
                .on_action(cx.listener(|this, _: &DeliverEdited, window, cx| {
                    this.deliver_edited(window, cx);
                }))
                .on_action(cx.listener(|this, _: &EndEditing, window, cx| {
                    this.end_editing(window, cx);
                }))
                .size_full()
                .p(u(12.0))
                .child(Textarea::new(field).aria_label("Edit text").h_full())
                .into_any_element();
        }
        let doubt = HighlightStyle {
            underline: Some(UnderlineStyle {
                thickness: px(1.0),
                color: Some(cx.tokens().warning),
                wavy: true,
            }),
            ..HighlightStyle::default()
        };
        let doubtful = self.doubtful.iter().map(|place| (place.clone(), doubt));
        let words = StyledText::new(self.shown.clone()).with_highlights(doubtful);
        let whole = div()
            .id("scan-text")
            .role(Role::Label)
            .aria_label(self.shown.clone())
            .test_support()
            .w_full()
            .min_h_full()
            .px(u(PADDING))
            .py(u(12.0))
            .cursor_text()
            .child(words)
            .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                if !event.is_right_click() {
                    this.perform(Act::EditText, window, cx);
                }
            }))
            .entry_menu_of(
                cx.weak_entity(),
                Some(&self.current),
                |view, window, cx| view.focus(window, cx),
                |view, popup, _, cx| menu(view, popup, cx),
            );
        self.scrolling("scan-scroll", whole, cx).into_any_element()
    }

    fn scrolling(&self, id: &'static str, content: impl IntoElement, cx: &App) -> Div {
        div()
            .relative()
            .size_full()
            .line_height(u(20.0))
            .child(
                div()
                    .id(id)
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(content),
            )
            .child(edge_fades(&self.scroll, Axis::Vertical, cx.tokens().panel))
    }

    fn render_codes(&self, cx: &mut Context<Self>) -> AnyElement {
        let found = match &self.session.codes {
            CodesState::Waiting => return self.render_waiting("Looking for codes\u{2026}", cx),
            CodesState::Failed(reason) => {
                let title = "The picture was not read";
                return EmptyState::new("circle-alert", title, reason.clone()).into_any_element();
            }
            CodesState::Read(found) => found,
        };
        let Some(code) = self.session.code() else {
            return EmptyState::new("scan-qr-code", "No code found", NO_CODE).into_any_element();
        };
        let is_one = found.codes.len() == 1;
        let details = div()
            .id("scan-details")
            .role(Role::Group)
            .aria_label(facts::heading(code))
            .test_support()
            .w_full()
            .min_h_full()
            .child(self.render_code(code, cx))
            .entry_menu_of(
                cx.weak_entity(),
                is_one.then_some(&self.current),
                |view, window, cx| view.focus(window, cx),
                |view, popup, _, cx| menu(view, popup, cx),
            );
        let details = self.scrolling("scan-code-scroll", details, cx);
        if is_one {
            return details.into_any_element();
        }
        let separator = cx.tokens().separator;
        div()
            .size_full()
            .flex()
            .child(
                div()
                    .w(u(LIST_WIDTH))
                    .h_full()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .border_r_1()
                    .border_color(separator)
                    .children(self.render_picture(found, cx))
                    .child(self.render_list(found, cx)),
            )
            .child(div().flex_1().min_w_0().h_full().child(details))
            .into_any_element()
    }

    /// The picture with the numbers of the codes in it.
    fn render_picture(&self, found: &FoundCodes, cx: &App) -> Option<impl IntoElement + use<>> {
        let tokens = cx.tokens();
        let picture = found.thumbnail.clone()?;
        let place = Drawn::fit(found.size, PICTURE);
        let marks: Vec<_> = (found.codes.iter().enumerate())
            .map(|(index, code)| {
                let count = code.corners.len().max(1) as f32;
                let sum = (code.corners.iter())
                    .fold((0.0, 0.0), |(x, y), corner| (x + corner.0, y + corner.1));
                let at = |sum: f32, size: u32, start: f32, length: f32| {
                    start + sum / count / size as f32 * length - MARK / 2.0
                };
                let is_selected = index == self.session.selected;
                let (fill, color) = match is_selected {
                    true => (tokens.accent, tokens.on_accent),
                    false => (tokens.panel, tokens.text),
                };
                div()
                    .absolute()
                    .left(u(at(sum.0, found.size.0, place.x, place.width)))
                    .top(u(at(sum.1, found.size.1, place.y, place.height)))
                    .size(u(MARK))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .border_1()
                    .border_color(tokens.outline)
                    .bg(fill)
                    .text_size(u(text::SMALL))
                    .text_color(color)
                    .child((index + 1).to_string())
            })
            .collect();
        Some(
            div()
                .flex_none()
                .m(u((LIST_WIDTH - PICTURE.0) / 2.0))
                .relative()
                .w(u(PICTURE.0))
                .h(u(PICTURE.1))
                .rounded(px(radius::SMALL))
                .overflow_hidden()
                .bg(tokens.raised)
                .child(
                    img(ImageSource::Render(picture))
                        .absolute()
                        .left(u(place.x))
                        .top(u(place.y))
                        .w(u(place.width))
                        .h(u(place.height))
                        .object_fit(ObjectFit::Fill),
                )
                .children(marks),
        )
    }

    fn render_list(&self, found: &FoundCodes, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let count = found.codes.len();
        let rows: Vec<_> = (found.codes.iter().enumerate())
            .map(|(index, code)| {
                let is_selected = index == self.session.selected;
                let title = format!("{}  {}", index + 1, facts::heading(code));
                let label = format!(
                    "{}, {}, {}",
                    index + 1,
                    facts::kind(code),
                    facts::heading(code)
                );
                let select = move |view: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                    view.select(index, cx);
                    view.focus(window, cx);
                };
                div()
                    .id(("scan-code-row", index))
                    .test_support()
                    .child(
                        ListRow::new(("code", index), title)
                            .label(label)
                            .height(ListRow::COMPACT)
                            .selected(is_selected)
                            .position(index, count)
                            .on_click(cx.listener(move |view, _, window, cx| {
                                select(view, window, cx);
                            })),
                    )
                    .entry_menu_of(
                        cx.weak_entity(),
                        is_selected.then_some(&self.current),
                        select,
                        |view, popup, _, cx| menu(view, popup, cx),
                    )
            })
            .collect();
        div()
            .id("scan-codes")
            .role(Role::ListBox)
            .aria_label("Codes")
            .test_support()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(u(8.0))
            .pb(u(8.0))
            .children(rows)
    }

    fn render_code(&self, code: &Code, cx: &App) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let mono = cx.theme().mono_font_family.clone();
        let is_warning = matches!(code.payload, Payload::Link(_) | Payload::Address { .. });
        let notes: Vec<_> = (facts::notes(code).into_iter().enumerate())
            .map(|(index, words)| {
                div()
                    .id(("scan-warning", index))
                    .child(self.render_note("words", words, is_warning, None, cx))
            })
            .collect();
        let raw = self.is_raw.then(|| visible(&code.text));
        let body = match &code.payload {
            _ if raw.is_some() => {
                let raw = SharedString::from(raw.unwrap_or_default());
                div()
                    .id("scan-raw")
                    .role(Role::Label)
                    .aria_label(raw.clone())
                    .test_support()
                    .font_family(mono)
                    .child(raw)
                    .into_any_element()
            }
            Payload::Link(link) => {
                let (host, url) = (visible(&link.host), SharedString::from(visible(&link.url)));
                div()
                    .flex()
                    .flex_col()
                    .gap(u(4.0))
                    .child(
                        div()
                            .id("scan-host")
                            .role(Role::Heading)
                            .aria_label(host.clone())
                            .test_support()
                            .text_size(u(text::TITLE))
                            .line_height(u(24.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(host),
                    )
                    .child(
                        div()
                            .id("scan-address")
                            .role(Role::Label)
                            .aria_label(url.clone())
                            .test_support()
                            .text_color(tokens.text_secondary)
                            .child(url),
                    )
                    .into_any_element()
            }
            Payload::Text(_) | Payload::Product(_) | Payload::Address { .. } | Payload::Binary => {
                let is_binary = code.payload == Payload::Binary;
                let words = SharedString::from(match is_binary {
                    true => facts::bytes(code),
                    false => visible(&code.text),
                });
                div()
                    .id("scan-text")
                    .role(Role::Label)
                    .aria_label(words.clone())
                    .test_support()
                    .when(is_binary, |this| this.font_family(mono))
                    .child(words)
                    .into_any_element()
            }
            _ => self.render_facts(code, cx),
        };
        div()
            .flex()
            .flex_col()
            .gap(u(12.0))
            .px(u(PADDING))
            .py(u(16.0))
            .children(notes)
            .child(body)
    }

    fn render_facts(&self, code: &Code, cx: &App) -> AnyElement {
        let tokens = cx.tokens();
        let mono = cx.theme().mono_font_family.clone();
        let rows = facts::facts(code).into_iter().map(|fact| {
            let is_hidden = fact.is_secret && !self.is_revealed;
            let value = match is_hidden {
                true => SharedString::from(DOTS),
                false => fact.value.into(),
            };
            let label = match is_hidden {
                true => format!("{}: hidden", fact.label),
                false => format!("{}: {value}", fact.label),
            };
            div()
                .id(fact.label)
                .role(Role::Label)
                .aria_label(label)
                .test_support()
                .flex()
                .gap(u(16.0))
                .child(
                    div()
                        .w(u(88.0))
                        .flex_none()
                        .text_color(tokens.text_secondary)
                        .child(fact.label),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .when(fact.is_secret && !is_hidden, |this| {
                            this.font_family(mono.clone())
                        })
                        .child(value),
                )
        });
        div()
            .flex()
            .flex_col()
            .gap(u(8.0))
            .children(rows)
            .into_any_element()
    }

    /// What is going on, at the left of the footer.
    fn render_message(&self, cx: &App) -> AnyElement {
        let tokens = cx.tokens();
        let line = |words: SharedString, role, color| {
            div()
                .id("scan-message")
                .role(role)
                .aria_label(words.clone())
                .test_support()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(color)
                .child(words)
                .into_any_element()
        };
        if let Some(problem) = &self.problem {
            return line(problem.clone(), Role::Alert, tokens.danger);
        }
        if let Some(question) = self.question {
            let words = match question {
                Question::Paste(_) => "Several lines: in a terminal, each may run.",
                Question::Secret(_) => "Other clipboard managers may keep this.",
            };
            return line(words.into(), Role::Alert, tokens.warning);
        }
        let mut words = String::new();
        if self.is_removed && self.session.wanted == Wanted::Code {
            words = "The picture is no longer in the clipboard history.".to_owned();
        } else if self.session.wanted == Wanted::Text
            && !self.shown.is_empty()
            && self.editor.is_none()
        {
            words = line_count(&self.shown);
            if !self.doubtful.is_empty() {
                words.push_str(". Underlined words may be wrong.");
            }
        }
        line(words.into(), Role::Status, tokens.text_secondary)
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let (strong, quiet, separator) = (tokens.text, tokens.text_secondary, tokens.separator);
        let place = Where::ScanResult;
        let line = || div().w(px(1.0)).h(u(16.0)).bg(separator);
        let footer = div()
            .h(u(FOOTER_HEIGHT))
            .flex_none()
            .flex()
            .items_center()
            .gap(u(4.0))
            .pl(u(PADDING))
            .pr(u(ROW_INSET))
            .child(self.render_message(cx));
        let items = self.items(cx);
        if self.editor.is_some() {
            let title = items
                .first()
                .map_or(Delivery::Copy.name(), |item| item.title);
            let keys = builtin_keys::DELIVER_EDITED.keys;
            return footer
                .child(
                    key_button("scan-primary", title, keys, strong, place, cx).on_click(
                        cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.deliver_edited(window, cx);
                        }),
                    ),
                )
                .child(line())
                .child(
                    key_button("end-editing", "Done", "Escape", quiet, place, cx).on_click(
                        cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.end_editing(window, cx);
                        }),
                    ),
                );
        }
        if let Some(question) = self.question {
            let first = match question {
                Question::Paste(_) => "Copy",
                Question::Secret(_) => "Copy Anyway",
            };
            let second = match question {
                Question::Paste(_) => Some("Paste"),
                Question::Secret(_) => None,
            };
            let keys = builtin_keys::ACCEPT_SCAN.keys;
            let more = builtin_keys::ACCEPT_SCAN_OTHERWISE.keys;
            return footer
                .child(
                    key_button("answer-first", first, keys, strong, place, cx).on_click(
                        cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.answer(true, window, cx);
                        }),
                    ),
                )
                .children(second.map(|second| {
                    key_button("answer-second", second, more, quiet, place, cx).on_click(
                        cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.answer(false, window, cx);
                        }),
                    )
                }));
        }
        let is_first = |item: &&Item| item.key == Some(&builtin_keys::ACCEPT_SCAN);
        let primary = items.first().filter(is_first).copied();
        let has_items = !items.is_empty();
        footer
            .when_some(primary, |this, item| {
                let keys = builtin_keys::ACCEPT_SCAN.keys;
                this.child(
                    key_button("scan-primary", item.title, keys, strong, place, cx).on_click(
                        cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.perform(item.act, window, cx);
                        }),
                    ),
                )
                .child(line())
            })
            // Where nothing was read, there is a button for the only thing to do.
            .when(has_items && primary.is_some(), |this| {
                let keys = builtin_keys::SCAN_ACTIONS.keys;
                this.child(
                    key_button("scan-actions", "Actions", keys, quiet, place, cx).on_click(
                        cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.current.dispatch_action(&ShowContextMenu, window, cx);
                        }),
                    ),
                )
            })
    }
}

impl Render for ScanView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let header = self.render_header(cx);
        let body = match self.session.wanted {
            Wanted::Text => self.render_text(cx),
            Wanted::Code => self.render_codes(cx),
        };
        let footer = self.render_footer(cx);
        let separator = cx.tokens().separator;
        let line = || div().h(px(1.0)).flex_none().bg(separator);
        div()
            .id("scan-result")
            .role(Role::Group)
            .aria_label("Scan result")
            .track_focus(&self.focus)
            .entry_menus(&self.current)
            .on_key_down(cx.listener(Self::key_pressed))
            .on_modifiers_changed(cx.listener(|this, event: &ModifiersChangedEvent, _, cx| {
                if !event.modified() {
                    this.hand_over(cx);
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .text_size(u(text::BODY))
            .text_color(cx.tokens().text)
            .child(header)
            .child(line())
            .child(div().flex_1().min_h_0().child(body))
            .child(line())
            .child(footer)
    }
}
