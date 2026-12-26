//! Conversations with AI models: the page, and the answers in the palette.
//!
//! - [`hub`]: what the page and the palette share. It outlives the windows, so an answer goes on
//!   while the page is closed.
//! - [`session`]: one conversation and the answer that is arriving.
//! - [`thread`], [`composer`], [`list`], [`providers`]: the parts of the page.
//! - [`answer`]: the view inside the palette.

pub mod answer;
mod choose;
mod composer;
mod failure;
mod history;
pub mod hub;
mod list;
mod parts;
mod picker;
mod providers;
pub mod session;
pub mod thread;

use super::Page;
use crate::builtin_keys;
use crate::services::{Prompt, Request, Services};
use crate::shell::page_width;
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{
    ActionTooltip as _, EmptyState, Named as _, PageScaffold, Unavailable, Weight, icon,
    page_action,
};
use composer::Composer;
use deck_core::command::{Command, Invocation, category};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hub::{Hub, Place, Wish};
use list::{ConversationList, ListEvent};
use providers::ProvidersView;
use serde::Deserialize;
use session::Session;
use std::sync::Arc;
use thread::{ThreadEvent, ThreadView};

actions!(
    ai,
    [
        /// Begins a conversation.
        NewChat,
        /// Puts the cursor into the field for a question.
        FocusQuestion,
        /// Puts the cursor into the search field of the conversations.
        Search,
        /// Copies the last answer.
        CopyAnswer,
        /// Asks the last question again.
        AskAgain,
        /// Closes the providers.
        Back,
        /// Scrolls the conversation up.
        ScrollUp,
        /// Scrolls the conversation down.
        ScrollDown
    ]
);

const CONTEXT: &str = "Ai";
/// The width of the page, in design pixels, below which the conversations take the place of the
/// thread instead of standing beside it.
const SINGLE_BELOW: f32 = 560.0;
const LIST: f32 = 232.0;
/// The width of the page from which the list may have more of the titles.
const WIDE_FROM: f32 = 800.0;
const WIDE_LIST: f32 = 256.0;

/// The width of the list with the conversations on a page this wide.
fn list_width(page: f32) -> f32 {
    if page < SINGLE_BELOW {
        page
    } else if page < WIDE_FROM {
        LIST
    } else {
        WIDE_LIST
    }
}

/// The page's view.
pub struct AiPage {
    hub: Entity<Hub>,
    session: Entity<Session>,
    thread: Entity<ThreadView>,
    composer: Entity<Composer>,
    list: Entity<ConversationList>,
    providers: Option<Entity<ProvidersView>>,
    /// The conversations are shown although there is no room beside the thread.
    list_open: bool,
    question: FocusHandle,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AskArgs {
    prompt: String,
}

fn register_commands(services: &Services, wishes: &deck_core::flume::Sender<Wish>) {
    let ask = services.ai.clone();
    services.commands.register(
        Command::new("ai.ask", "Ask AI")
            .with_category(category::AI)
            .with_icon("sparkles")
            .with_keywords(["question", "prompt", "chat"]),
        Arc::new(move |invocation: &Invocation| {
            let text = if invocation.args.is_null() {
                String::new()
            } else {
                invocation.parse_args::<AskArgs>()?.prompt
            };
            ask.ask(Prompt { text, submit: true });
            Ok(())
        }),
    );
    for (id, title, symbol, keywords, wish) in [
        (
            "ai.new_chat",
            "New AI Chat",
            "message-square-plus",
            ["conversation", "ask"],
            Wish::New,
        ),
        (
            "ai.focus",
            "Go to AI Question",
            "text-cursor-input",
            ["ask", "chat"],
            Wish::Focus,
        ),
        (
            "ai.providers",
            "AI Providers",
            "key-round",
            ["api key", "endpoint"],
            Wish::Providers,
        ),
    ] {
        let (wishes, requests) = (wishes.clone(), services.requests());
        services.commands.register(
            Command::new(id, title)
                .with_category(category::AI)
                .with_icon(symbol)
                .with_keywords(keywords),
            Arc::new(move |_: &Invocation| {
                // Both fail only while quitting.
                let _ = wishes.send(wish);
                let _ = requests.send(Request::OpenPage(AiPage::ID.into()));
                Ok(())
            }),
        );
    }
}

impl Page for AiPage {
    const ID: &'static str = "ai";
    const TITLE: &'static str = "AI";
    const ICON: &'static str = "sparkles";

    fn install(cx: &mut App) {
        let wishes = hub::install(cx);
        register_commands(Services::global(cx), &wishes);
        let (page, field) = (Some(CONTEXT), Some("Ai > Input"));
        cx.bind_keys([
            builtin_keys::NEW_CHAT.bind(NewChat, page, cx),
            builtin_keys::FOCUS_QUESTION.bind(FocusQuestion, page, cx),
            builtin_keys::SEARCH_CHATS.bind(Search, page, cx),
            builtin_keys::COPY_ANSWER.bind(CopyAnswer, page, cx),
            builtin_keys::ASK_AGAIN.bind(AskAgain, page, cx),
            KeyBinding::new("escape", Back, page),
            KeyBinding::new("pageup", ScrollUp, page),
            KeyBinding::new("pagedown", ScrollDown, page),
            // These beat what a text field does with them.
            builtin_keys::NEW_CHAT.bind(NewChat, field, cx),
            builtin_keys::FOCUS_QUESTION.bind(FocusQuestion, field, cx),
            builtin_keys::SEARCH_CHATS.bind(Search, field, cx),
            builtin_keys::COPY_ANSWER.bind(CopyAnswer, field, cx),
            builtin_keys::ASK_AGAIN.bind(AskAgain, field, cx),
            KeyBinding::new("pageup", ScrollUp, field),
            KeyBinding::new("pagedown", ScrollDown, field),
        ]);
        composer::bind_keys(cx);
        list::bind_keys(cx);
        picker::bind_keys(cx);
        answer::install(cx);
    }

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hub = hub::hub(cx);
        hub.update(cx, |hub, cx| {
            hub.wake();
            hub.take_pending(cx);
        });
        let session = hub.read(cx).current().clone();
        let composer = cx.new(|cx| Composer::new(hub.clone(), session.clone(), window, cx));
        let list = cx.new(|cx| ConversationList::new(hub.clone(), window, cx));
        cx.subscribe_in(&list, window, |this, _, event, window, cx| match event {
            ListEvent::Opened => {
                let narrow = page_width(window) < SINGLE_BELOW;
                if narrow && this.list_open {
                    this.list_open = false;
                    this.focus_question(window, cx);
                }
                cx.notify();
            }
            ListEvent::Write => {
                this.list_open = false;
                this.focus_question(window, cx);
            }
        })
        .detach();
        cx.observe_in(&hub, window, |this, _, window, cx| this.follow(window, cx))
            .detach();
        let question = composer.read(cx).focus_handle(cx);
        let thread = Self::thread(&session, window, cx);
        let mut this = Self {
            hub,
            session,
            thread,
            composer,
            list,
            providers: None,
            list_open: false,
            question,
        };
        this.follow(window, cx);
        this
    }

    fn initial_focus(&self) -> Option<FocusHandle> {
        Some(self.question.clone())
    }
}

impl AiPage {
    /// The thread that is shown.
    pub fn thread_view(&self) -> &Entity<ThreadView> {
        &self.thread
    }

    fn thread(
        session: &Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ThreadView> {
        let thread = cx.new(|cx| ThreadView::new(session.clone(), false, cx));
        cx.subscribe_in(&thread, window, |this, _, event, window, cx| match event {
            ThreadEvent::Edit => this
                .composer
                .update(cx, |composer, cx| composer.edit_last(window, cx)),
            ThreadEvent::Fix(fix) => {
                let id = match fix {
                    failure::Fix::NewChat => {
                        this.new_chat(cx);
                        return;
                    }
                    failure::Fix::Provider(id) => Some(id.clone()),
                    _ => None,
                };
                this.hub
                    .update(cx, |hub, cx| hub.go(Place::Providers(id), cx));
            }
        })
        .detach();
        thread
    }

    /// Shows what the hub says is open.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hub = self.hub.read(cx);
        let current = hub.current().clone();
        let place = hub.place().clone();
        if current != self.session {
            self.session = current;
            self.thread = Self::thread(&self.session, window, cx);
            let session = self.session.clone();
            self.composer.update(cx, |composer, cx| {
                composer.set_session(session, window, cx);
            });
        }
        let chat = place == Place::Chat;
        match place {
            Place::Chat => {
                if self.providers.take().is_some() {
                    self.focus_question(window, cx);
                }
            }
            Place::Providers(id) if self.providers.is_none() => {
                let hub = self.hub.clone();
                let view = cx.new(|cx| ProvidersView::new(hub, id, window, cx));
                view.read(cx).focus_handle().focus(window, cx);
                self.providers = Some(view);
            }
            Place::Providers(_) => {}
        }
        if chat && self.hub.update(cx, |hub, _| hub.take_focus()) {
            self.list_open = false;
            self.focus_question(window, cx);
        }
        cx.notify();
    }

    fn focus_question(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.composer
            .update(cx, |composer, cx| composer.focus(window, cx));
    }

    fn show_chat(&mut self, cx: &mut Context<Self>) {
        self.hub.update(cx, |hub, cx| hub.go(Place::Chat, cx));
    }

    fn new_chat(&mut self, cx: &mut Context<Self>) {
        self.hub.update(cx, |hub, cx| {
            hub.new_chat(cx);
        });
    }

    fn toggle_providers(&mut self, cx: &mut Context<Self>) {
        let place = if self.providers.is_some() {
            Place::Chat
        } else {
            Place::Providers(None)
        };
        self.hub.update(cx, |hub, cx| hub.go(place, cx));
    }

    fn scroll(&self, distance: f32, window: &Window, cx: &mut Context<Self>) {
        self.thread
            .update(cx, |thread, cx| thread.scroll_by(distance, window, cx));
    }

    /// Whether the thread is on the screen, and not the providers or the list in its place.
    fn shows_thread(&self, window: &Window) -> bool {
        let covered = self.list_open && page_width(window) < SINGLE_BELOW;
        self.providers.is_none() && !covered
    }

    /// The thread, or what stands in its place while there is nothing in it.
    fn chat(&self, cx: &mut Context<Self>) -> AnyElement {
        let hub = self.hub.read(cx);
        let session = self.session.read(cx);
        let content = if let Some((problem, fix)) = hub.problem().filter(|_| session.is_blank()) {
            unavailable(problem, fix)
        } else if session.is_blank() {
            let none_ready = !hub.providers().is_empty() && hub.default_provider().is_none();
            if none_ready {
                EmptyState::new(
                    "sparkles",
                    "Set up a provider",
                    "Add an API key, or install claude, codex or ollama. Installed tools are \
                     detected automatically.",
                )
                .action(
                    parts::primary("ai-setup", "Open providers")
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_providers(cx))),
                )
                .into_any_element()
            } else {
                let mut text = "Chats are saved on this computer.".to_owned();
                if let Some(name) = choose::provider_name(hub, session) {
                    text.push_str(&format!(" Questions are sent to {name}."));
                }
                EmptyState::new("sparkles", "New chat", text)
                    .action(
                        div()
                            .flex()
                            .items_center()
                            .gap(u(8.0))
                            .text_color(cx.tokens().text_tertiary)
                            .child(parts::typed_key("@", cx))
                            .child("asks from the palette"),
                    )
                    .into_any_element()
            }
        } else {
            self.thread.clone().into_any_element()
        };
        let problem = hub.problem().filter(|_| !session.is_blank());
        let tokens = cx.tokens();
        div()
            .size_full()
            .min_w_0()
            .flex()
            .flex_col()
            .child(div().flex_1().min_h_0().child(content))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .items_center()
                    .px(u(20.0))
                    .pt(u(4.0))
                    .pb(u(16.0))
                    .when_some(problem, |this, (problem, fix)| {
                        this.child(
                            div()
                                .id("ai-problem")
                                .role(Role::Alert)
                                .aria_label(format!("{problem} {fix}"))
                                .test_support()
                                .w_full()
                                .max_w(u(720.0))
                                .pb(u(8.0))
                                .line_height(u(20.0))
                                .text_color(tokens.text_secondary)
                                .child(format!("{problem} {fix}")),
                        )
                    })
                    .child(div().w_full().max_w(u(720.0)).child(self.composer.clone())),
            )
            .into_any_element()
    }
}

impl Render for AiPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let single = page_width(window) < SINGLE_BELOW;
        let in_providers = self.providers.is_some();
        let color = cx.tokens().text_secondary;
        let separator = cx.tokens().separator;
        let title: SharedString = if in_providers {
            "AI Providers".into()
        } else {
            let session = self.session.read(cx);
            let title = &session.conversation().title;
            match title.split_whitespace().collect::<Vec<_>>().join(" ") {
                title if !title.is_empty() => title.into(),
                _ if session.is_blank() => "New chat".into(),
                _ => "Untitled".into(),
            }
        };
        let mut page = PageScaffold::new(title).long_title();
        if in_providers {
            page = page.action(
                page_action("ai-done", "Done", None, Weight::Side, false, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.show_chat(cx))),
            );
        } else {
            if single {
                let label = if self.list_open {
                    "Hide chats"
                } else {
                    "Show chats"
                };
                page = page.action(
                    Button::new("ai-show-list")
                        .ghost()
                        .icon(icon("panel-left", 16.0, color))
                        .toggled(self.list_open)
                        .tooltip(label)
                        .accessibility_label(label)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.list_open = !this.list_open;
                            if this.list_open {
                                this.list
                                    .update(cx, |list, cx| list.focus_search(window, cx));
                            } else {
                                this.focus_question(window, cx);
                            }
                            cx.notify();
                        })),
                );
            }
            page = page
                .action(
                    Button::new("ai-providers-button")
                        .ghost()
                        .icon(icon("settings-2", 16.0, color))
                        .tooltip("Providers")
                        .accessibility_label("Providers")
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_providers(cx))),
                )
                .action({
                    // A new chat is there already while nothing was said in it.
                    let weight = Weight::beside_empty(self.session.read(cx).is_blank());
                    page_action("ai-new", "New chat", Some("square-pen"), weight, single, cx)
                        .tooltip_with_keys("New chat", &NewChat, CONTEXT, cx)
                        .on_click(cx.listener(|this, _, _, cx| this.new_chat(cx)))
                });
        }
        let content = if let Some(providers) = &self.providers {
            providers.clone().into_any_element()
        } else if single && self.list_open {
            div()
                .size_full()
                .child(self.list.clone())
                .into_any_element()
        } else {
            let chat = self.chat(cx);
            div()
                .size_full()
                .flex()
                .when(!single, |this| {
                    this.child(
                        div()
                            .flex_none()
                            .w(u(list_width(page_width(window))))
                            .h_full()
                            .border_r_1()
                            .border_color(separator)
                            .child(self.list.clone()),
                    )
                })
                .child(div().flex_1().min_w_0().h_full().child(chat))
                .into_any_element()
        };
        div()
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &NewChat, _, cx| this.new_chat(cx)))
            .on_action(cx.listener(|this, _: &FocusQuestion, window, cx| {
                this.show_chat(cx);
                this.list_open = false;
                this.focus_question(window, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &Search, window, cx| {
                this.show_chat(cx);
                this.list_open = true;
                this.list
                    .update(cx, |list, cx| list.focus_search(window, cx));
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &CopyAnswer, window, cx| {
                if !this.shows_thread(window) {
                    cx.propagate();
                    return;
                }
                if let Some(answer) = this.session.read(cx).last_answer() {
                    let answer = ClipboardItem::new_string(answer.to_owned());
                    cx.write_to_clipboard(answer);
                }
            }))
            .on_action(cx.listener(|this, _: &AskAgain, window, cx| {
                if !this.shows_thread(window) {
                    cx.propagate();
                    return;
                }
                this.session.update(cx, |session, cx| session.retry(cx));
            }))
            .on_action(cx.listener(|this, _: &Back, window, cx| {
                if this.providers.is_some() {
                    this.show_chat(cx);
                } else if this.list_open && page_width(window) < SINGLE_BELOW {
                    this.list_open = false;
                    this.focus_question(window, cx);
                    cx.notify();
                } else if !this.session.update(cx, |session, cx| session.stop(cx)) {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &ScrollUp, window, cx| {
                if this.shows_thread(window) {
                    this.scroll(-300.0, window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &ScrollDown, window, cx| {
                if this.shows_thread(window) {
                    this.scroll(300.0, window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .size_full()
            .text_size(u(text::BODY))
            .text_color(cx.tokens().text)
            .child(page.content(content))
    }
}

/// What the page says while the service does not run, with the way to the file its settings are in.
pub(super) fn unavailable(problem: SharedString, fix: SharedString) -> AnyElement {
    Unavailable::new("AI is not available", problem)
        .fix(Some(fix).filter(|fix| !fix.is_empty()))
        .action(
            Button::new("open-settings-file")
                .outline()
                .named("Open settings.toml")
                .on_click(|_, _, cx| {
                    let file = Services::global(cx).paths.settings_file();
                    cx.open_with_system(&file);
                }),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use crate::assets::{Assets, icon_path};
    use gpui_kit::AssetSource as _;

    /// A missing icon is only an empty place, which nobody would notice.
    #[test]
    fn the_icons_exist() {
        for name in [
            "arrow-down",
            "arrow-up",
            "check",
            "chevron-down",
            "chevron-right",
            "circle-alert",
            "cloud",
            "copy",
            "corner-down-left",
            "ellipsis",
            "key-round",
            "message-square-plus",
            "panel-left",
            "pencil",
            "plus",
            "rotate-cw",
            "search",
            "server",
            "settings-2",
            "sparkles",
            "square",
            "square-pen",
            "square-terminal",
            "text-cursor-input",
            "wand-sparkles",
            "x",
        ] {
            assert!(Assets.load(&icon_path(name)).unwrap().is_some(), "{name}");
        }
    }
}
