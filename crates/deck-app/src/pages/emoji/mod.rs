//! Emojis and symbols: the picker, to look around in, and everything that can be set about it.
//!
//! The picker that opens over other applications is the same view in a window of its own; see
//! [`crate::emoji`]. Here picking copies, because there is no application to go back to.

mod options;

use super::Page;
use crate::emoji::{EmojiPicker, EmojiStart, Place};
use crate::services::{Request, Services};
use crate::ui::{PageScaffold, Segmented};
use deck_core::command::{Command, CommandId, category};
use deck_core::keys::{Key, Modifiers};
use deck_core::platform::Platform;
use deck_core::shortcut::Shortcut;
use deck_emoji::Catalog;
use gpui_kit::*;
use options::Options;
use std::sync::Arc;

/// Opens the picker over the application that has the focus, or closes it.
pub const TOGGLE: &str = "emoji.toggle";
/// Opens the picker with the selected or copied text, to write it in another style.
pub const STYLE_TEXT: &str = "emoji.style_text";

/// Whether the page was asked for its settings before it existed.
#[derive(Default)]
struct Target(bool);

impl Global for Target {}

/// Opens the main window at the settings of the picker.
pub fn open_settings(cx: &mut App) {
    cx.set_global(Target(true));
    Services::global(cx).request(Request::OpenPage(EmojiPage::ID.into()));
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum View {
    Browse,
    Settings,
}

/// The page's view.
pub struct EmojiPage {
    view: View,
    picker: Entity<EmojiPicker>,
    options: Entity<Options>,
    focus: FocusHandle,
}

impl Page for EmojiPage {
    const ID: &'static str = "emoji";
    const TITLE: &'static str = "Emojis";
    const ICON: &'static str = "face-slightly-smiling";

    fn install(cx: &mut App) {
        cx.default_global::<Target>();
        register(Services::global(cx));
    }

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe_global_in::<Target>(window, |this, window, cx| this.go_to_target(window, cx))
            .detach();
        let mut this = Self {
            view: View::Browse,
            picker: cx.new(|cx| EmojiPicker::new(Place::Page, window, cx)),
            options: cx.new(|cx| Options::new(window, cx)),
            focus: cx.focus_handle(),
        };
        this.go_to_target(window, cx);
        this
    }

    fn shown(&mut self, visible: bool, _: &mut Window, cx: &mut Context<Self>) {
        if visible {
            // What was picked in the popup meanwhile.
            self.picker.update(cx, |picker, cx| picker.reload(cx));
            self.options.update(cx, |options, cx| options.look(cx));
        }
    }

    fn initial_focus(&self) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }
}

impl EmojiPage {
    fn go_to_target(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if cx.global::<Target>().0 {
            cx.set_global(Target(false));
            self.show(View::Settings, window, cx);
        }
    }

    fn show(&mut self, view: View, window: &mut Window, cx: &mut Context<Self>) {
        self.view = view;
        match view {
            View::Browse => self.picker.update(cx, |picker, cx| {
                picker.reload(cx);
                picker.focus(window, cx);
            }),
            View::Settings => self.options.update(cx, |options, cx| options.look(cx)),
        }
        cx.notify();
    }

    /// Changes to the settings, as [`open_settings`] does.
    pub fn show_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show(View::Settings, window, cx);
    }

    /// The picker on the page.
    pub fn picker(&self) -> &Entity<EmojiPicker> {
        &self.picker
    }
}

impl Render for EmojiPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let views = Segmented::new(
            "emoji-views",
            "View",
            vec!["Browse".into(), "Settings".into()],
            Some(self.view as usize),
        )
        .on_change({
            let page = cx.weak_entity();
            move |index, window, cx| {
                let view = match index {
                    0 => View::Browse,
                    _ => View::Settings,
                };
                // Fails only while the window closes.
                let _ = page.update(cx, |page, cx| page.show(view, window, cx));
            }
        });
        let content: AnyView = match self.view {
            View::Browse => self.picker.clone().into(),
            View::Settings => self.options.clone().into(),
        };
        div()
            .size_full()
            .track_focus(&self.focus)
            .child(PageScaffold::new(Self::TITLE).views(views).content(content))
    }
}

/// Super+., as on Windows and in Plasma. On macOS that is Command+., which cancels in many
/// applications, so Control comes with it, as in the system's own Control+Command+Space.
fn toggle_shortcut() -> Shortcut {
    let modifiers = match Platform::current() {
        Platform::Linux | Platform::Windows => Modifiers::META,
        Platform::MacOs => Modifiers::CTRL | Modifiers::META,
    };
    Shortcut::new(modifiers, Key::Period)
}

fn register(services: &Services) {
    let add = |command: Command, start: EmojiStart| {
        let requests = services.requests();
        services.commands.register(
            command.with_category(category::APP),
            Arc::new(move |_| {
                if requests.send(Request::ToggleEmoji(start.clone())).is_err() {
                    log::warn!("a command ran after the application had quit");
                }
                Ok(())
            }),
        );
    };
    add(
        Command::new(TOGGLE, "Emoji Picker")
            .with_icon(EmojiPage::ICON)
            .with_keywords([
                "emoji",
                "symbols",
                "characters",
                "unicode",
                "smiley",
                "kaomoji",
            ])
            .with_shortcut(toggle_shortcut()),
        EmojiStart::default(),
    );
    add(
        Command::new(STYLE_TEXT, "Style Selected or Copied Text")
            .with_icon("type")
            .with_keywords([
                "emoji", "fancy", "font", "bold", "script", "letters", "unicode",
            ]),
        EmojiStart {
            style_text: true,
            ..EmojiStart::default()
        },
    );
    for (id, title) in Catalog::category_titles() {
        add(
            Command::new(
                category_command(id),
                format!("Emoji Picker: {}", title_case(title)),
            )
            .with_icon(crate::emoji::category_icon(id))
            .with_keywords(["emoji", "symbols", "characters"]),
            EmojiStart {
                category: Some(id.to_owned()),
                ..EmojiStart::default()
            },
        );
    }
}

/// The title of a category as the titles of commands are written: "Lines, Boxes and Blocks".
fn title_case(title: &str) -> String {
    let words = title.split(' ').map(|word| {
        let mut letters = word.chars();
        match letters.next() {
            Some(first) if word != "and" => first.to_uppercase().chain(letters).collect(),
            _ => word.to_owned(),
        }
    });
    words.collect::<Vec<String>>().join(" ")
}

/// The command that opens the picker at a category.
fn category_command(id: &str) -> CommandId {
    CommandId::new(format!("emoji.category.{id}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::{Assets, icon_path};
    use deck_core::command::Invocation;
    use deck_core::paths::Paths;
    use deck_core::settings::SettingsStore;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn titles_of_commands_have_capitals() {
        assert_eq!(
            title_case("Lines, boxes and blocks"),
            "Lines, Boxes and Blocks"
        );
        assert_eq!(title_case("Arrows"), "Arrows");
    }

    #[test]
    fn every_category_has_a_command() {
        let (services, requests) =
            Services::new(Paths::with_root("/nowhere"), SettingsStore::in_memory());
        register(&services);
        for category in Catalog::get().categories() {
            let id = category_command(category.id);
            let command = services.commands.get(id.as_str()).unwrap();
            assert!(id.is_well_formed(), "{id}");
            let title = title_case(category.title);
            assert_eq!(command.title, format!("Emoji Picker: {title}"));
            let icon = icon_path(command.icon.as_deref().unwrap());
            assert!(Assets.load(&icon).unwrap().is_some(), "{icon}");
            services.commands.invoke(&Invocation::new(id)).unwrap();
            let Ok(Request::ToggleEmoji(start)) = requests.try_recv() else {
                panic!("no request");
            };
            assert_eq!(start.category.as_deref(), Some(category.id));
        }
        let toggle = services.commands.get(TOGGLE).unwrap();
        let shortcut = toggle.default_shortcut.unwrap();
        assert_eq!(shortcut.is_valid_global(), Ok(()));
        let expected = match Platform::current() {
            Platform::MacOs => "Ctrl+Super+.",
            Platform::Linux | Platform::Windows => "Super+.",
        };
        assert_eq!(shortcut, expected.parse().unwrap());
    }
}
