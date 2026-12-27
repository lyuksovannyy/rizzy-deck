//! Small controls that the parts of the mixer share.

use crate::builtin_keys::BuiltinKey;
use crate::services::{Diagnostic, ServiceError, Services};
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{DISABLED, SteadyTooltip as _, icon};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Sizable as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::Cell;
use std::rc::Rc;

type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// A small button with an icon, which may stay pressed.
#[derive(IntoElement)]
pub struct IconToggle {
    id: ElementId,
    icon: SharedString,
    label: SharedString,
    name: Option<SharedString>,
    hint: Option<SharedString>,
    count: Option<usize>,
    on: Option<bool>,
    on_color: Option<Hsla>,
    plain: bool,
    focus: Option<FocusHandle>,
    tab_index: isize,
    disabled: bool,
    on_click: Option<ClickHandler>,
}

impl IconToggle {
    /// The width and height, in design pixels.
    pub const SIZE: f32 = 24.0;

    /// A button; the label is its tooltip and its name for assistive technology.
    pub fn new(
        id: impl Into<ElementId>,
        icon: impl Into<SharedString>,
        label: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            icon: icon.into(),
            label: label.into(),
            name: None,
            hint: None,
            count: None,
            on: None,
            on_color: None,
            plain: false,
            focus: None,
            tab_index: 0,
            disabled: false,
            on_click: None,
        }
    }

    /// Its name for assistive technology, where the label says how it stands. [`Self::on`] tells that.
    pub fn name(mut self, name: impl Into<SharedString>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// The key that does the same, for the tooltip.
    pub fn key(mut self, key: impl Into<SharedString>) -> Self {
        self.hint = Some(key.into());
        self
    }

    /// The same for one of the [list](crate::builtin_keys::ALL), which is not named while a shortcut
    /// of the user has it.
    pub fn builtin_key(mut self, key: &BuiltinKey, cx: &App) -> Self {
        self.hint = key.hint(cx).map(Into::into);
        self
    }

    /// Whether it is switched on. Without this it is a plain button.
    pub fn on(mut self, on: bool) -> Self {
        self.on = Some(on);
        self
    }

    /// The color of the icon while it is on; the accent otherwise.
    pub fn on_color(mut self, color: Hsla) -> Self {
        self.on_color = Some(color);
        self
    }

    /// Without the accent and with less contrast, for a button that every row of a list has.
    pub fn plain(mut self) -> Self {
        self.plain = true;
        self
    }

    /// A handle to give the button the keyboard with.
    pub fn track_focus(mut self, focus: &FocusHandle) -> Self {
        self.focus = Some(focus.clone());
        self
    }

    /// When Tab reaches it, among what is around it.
    pub fn tab_index(mut self, index: isize) -> Self {
        self.tab_index = index;
        self
    }

    /// A number next to the icon, unless it is 0.
    pub fn count(mut self, count: usize) -> Self {
        self.count = Some(count).filter(|count| *count > 0);
        self
    }

    /// Dims the button and takes it out of reach.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// What a click does.
    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }

    /// What it does, with the key that does the same.
    fn tooltip(&self) -> SharedString {
        match &self.hint {
            Some(key) => format!("{}  ({key})", self.label).into(),
            None => self.label.clone(),
        }
    }
}

impl RenderOnce for IconToggle {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = cx.tokens();
        let on = self.on.unwrap_or_default();
        let color = if on && self.plain {
            tokens.text_secondary
        } else if on {
            self.on_color.unwrap_or(tokens.accent_text)
        } else {
            match self.plain {
                true => tokens.text_tertiary,
                false => tokens.text_secondary,
            }
        };
        let tooltip = self.tooltip();
        // What is on differs by its background as well, and what warns has another than what is
        // chosen.
        let (rest, hovered, pressed) = match (on && !self.plain, self.on_color) {
            (true, Some(color)) => (color.opacity(0.2), color.opacity(0.28), color.opacity(0.36)),
            (true, None) => (
                tokens.selected,
                tokens.selected_hover,
                tokens.selected_pressed,
            ),
            (false, _) => (tokens.hovered.opacity(0.0), tokens.hovered, tokens.pressed),
        };
        let (index, enabled) = (self.tab_index, !self.disabled);
        div()
            .id(self.id)
            .role(Role::Button)
            .aria_label(self.name.unwrap_or(self.label))
            .aria_disabled(self.disabled)
            .when_some(self.on, |this, on| this.aria_toggled(on.into()))
            .test_support()
            .when_some(self.focus, |this, focus| {
                this.track_focus(&focus.tab_index(index).tab_stop(enabled))
            })
            .h(u(Self::SIZE))
            .min_w(u(Self::SIZE))
            .px(u(3.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .gap(u(2.0))
            .rounded(px(radius::SMALL))
            .border_1()
            .border_color(tokens.accent.opacity(0.0))
            .bg(rest)
            .text_size(u(text::SMALL))
            .text_color(color)
            .steady_tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            .when(self.disabled, |this| this.opacity(DISABLED))
            .when(!self.disabled, |this| {
                this.tab_index(index)
                    .hover(|style| style.bg(hovered))
                    .active(|style| style.bg(pressed))
                    .focus_visible(|style| style.border_color(tokens.accent))
            })
            .child(icon(&self.icon, 14.0, color))
            .children(self.count.map(|count| count.to_string()))
            .when_some(self.on_click.filter(|_| !self.disabled), |this, handler| {
                this.on_click(move |event, window, cx| {
                    // Not a click on what the button is in.
                    cx.stop_propagation();
                    handler(event, window, cx);
                })
            })
    }
}

/// A name on one line, which is cut where there is no room for it. Then its tooltip has all of it.
#[derive(IntoElement)]
pub struct Name {
    id: ElementId,
    text: SharedString,
}

impl Name {
    /// The id tells it from the other names around it.
    pub fn new(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            text: text.into(),
        }
    }
}

impl RenderOnce for Name {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let is_cut = window.use_keyed_state(self.id.clone(), cx, |_, _| false);
        let text = self.text;
        let whole = is_cut.read(cx).then(|| text.clone());
        let style = window.text_style();
        let size = style.font_size.to_pixels(window.rem_size());
        let run = style.to_run(text.len());
        let line = (window.text_system()).shape_line(text.clone(), size, &[run], None);
        let measure = canvas(
            move |bounds, window, cx| {
                // Rounded to whole pixels, a line may be a little wider than its place.
                let now = line.width > bounds.size.width + px(1.0);
                if *is_cut.read(cx) != now {
                    window.defer(cx, move |_, cx| {
                        is_cut.update(cx, |is_cut, cx| {
                            *is_cut = now;
                            cx.notify();
                        });
                    });
                }
            },
            |_, (), _, _| {},
        );
        div()
            .id(self.id)
            .test_support()
            .relative()
            .min_w_0()
            .truncate()
            .when_some(whole, |this, whole| {
                this.aria_label(whole.clone())
                    .steady_tooltip(move |window, cx| Tooltip::new(whole.clone()).build(window, cx))
            })
            .child(measure.absolute().inset_0())
            .child(text)
    }
}

/// A sentence or two in small type.
pub fn note(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_size(u(text::SMALL))
        .line_height(u(16.0))
        .text_color(cx.tokens().text_tertiary)
        .child(text.into())
}

/// A problem and its fix, in a row that says so without stopping anything.
pub fn problem_row(diagnostic: &Diagnostic, cx: &App) -> Div {
    let tokens = cx.tokens();
    div()
        .flex()
        .gap(u(12.0))
        .py(u(8.0))
        .text_size(u(text::BODY))
        .line_height(u(20.0))
        .child(
            div()
                .flex_none()
                .pt(u(2.0))
                .child(icon("triangle-alert", 16.0, tokens.danger)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .text_color(tokens.text)
                        .child(diagnostic.problem.clone()),
                )
                .when_some(diagnostic.fix.clone(), |this, fix| {
                    this.child(div().text_color(tokens.text_secondary).child(fix))
                }),
        )
}

/// The button in the header that shows what does not work, or hides it.
pub fn problems_toggle(count: usize, shown: bool) -> IconToggle {
    IconToggle::new("problems-toggle", "triangle-alert", "What does not work")
        .count(count)
        .on(shown)
}

/// The problems behind it, above the content of the page.
pub fn problems_list(problems: &[Diagnostic], cx: &App) -> impl IntoElement {
    div()
        .id("problems")
        .test_support()
        .flex_none()
        .max_h(u(220.0))
        .overflow_y_scroll()
        .px(u(20.0))
        .py(u(4.0))
        .border_b_1()
        .border_color(cx.tokens().separator)
        .children(problems.iter().map(|problem| problem_row(problem, cx)))
}

/// What a service that does not run says, as a title and a text.
pub(super) fn why(error: &ServiceError) -> (SharedString, SharedString) {
    match error {
        ServiceError::Unavailable { problem, fix, .. } => {
            let text = fix.clone().unwrap_or_default();
            (problem.clone().into(), text.into())
        }
        other => (other.to_string().into(), SharedString::default()),
    }
}

/// Tells the user why something did not work.
pub fn report<T, E: std::fmt::Display>(
    what: &str,
    result: Result<T, E>,
    services: &Services,
) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(error) => {
            services.notify.error(what, error);
            None
        }
    }
}

/// Asks for a name in a dialog, and calls `done` with it unless it is empty.
pub fn ask_name(
    title: impl Into<SharedString>,
    hint: impl Into<SharedString>,
    ok: impl Into<SharedString>,
    initial: impl Into<SharedString>,
    window: &mut Window,
    cx: &mut App,
    done: impl Fn(String, &mut Window, &mut App) + 'static,
) {
    let (title, hint, ok) = (title.into(), hint.into(), ok.into());
    let initial = initial.into();
    let field = cx.new(|cx| InputState::new(window, cx).default_value(initial));
    let done = Rc::new(done);
    let finish = {
        let field = field.clone();
        Rc::new(move |window: &mut Window, cx: &mut App| {
            let name = field.read(cx).value().trim().to_owned();
            if name.is_empty() {
                return false;
            }
            done(name, window, cx);
            true
        })
    };
    let focused = Cell::new(false);
    window.open_alert_dialog(cx, move |dialog, window, cx| {
        if !focused.replace(true) {
            field.update(cx, |field, cx| field.focus(window, cx));
        }
        let finish = finish.clone();
        dialog
            .title(title.clone())
            .confirm()
            .width(px(360.0))
            .ok_text(ok.clone())
            .cancel_text("Cancel")
            .on_ok(move |_, window, cx| finish(window, cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(u(8.0))
                    .child(
                        Input::new(&field)
                            .id("name")
                            .aria_label(title.clone())
                            .text_size(u(text::BODY)),
                    )
                    .child(note(hint.clone(), cx)),
            )
    });
}

/// A text, mostly a number, that is typed in the place where it stands.
pub struct Typing {
    input: Entity<InputState>,
}

impl Typing {
    /// Lets the user type, starting with `text`. `done` is told once, with what was typed unless it
    /// is still the same, and whether that was with Enter. The owner drops this then, or earlier to
    /// give up.
    pub fn open<V: 'static>(
        text: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<V>,
        current: impl Fn(&V) -> Option<&Self> + 'static,
        done: impl Fn(&mut V, Option<String>, bool, &mut Window, &mut Context<V>) + 'static,
    ) -> Self {
        let text = text.into();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(text.clone()));
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        cx.subscribe_in(&input, window, move |this, input, event, window, cx| {
            let enter = match event {
                InputEvent::PressEnter { .. } => true,
                InputEvent::Blur => false,
                _ => return,
            };
            // Escape was first, or another field is open by now.
            if !current(this).is_some_and(|typing| typing.input == *input) {
                return;
            }
            let typed = input.read(cx).value();
            let typed = (typed != text).then(|| typed.to_string());
            done(this, typed, enter, window, cx);
            cx.notify();
        })
        .detach();
        Self { input }
    }

    /// The field.
    pub fn field(&self, id: impl Into<ElementId>, label: impl Into<SharedString>) -> Input {
        Input::new(&self.input)
            .xsmall()
            .id(id)
            .aria_label(label.into())
    }
}

/// A value that opens a field when it is clicked. Tests find it once the caller has added
/// `test_support()`.
pub fn value_button(
    id: impl Into<ElementId>,
    label: impl std::fmt::Display,
    shown: impl Into<SharedString>,
    color: Hsla,
    tab_index: isize,
    cx: &App,
) -> Stateful<Div> {
    let tokens = cx.tokens();
    let shown = shown.into();
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(format!("{label}: {shown}. Type a value"))
        .tab_index(tab_index)
        .rounded(px(radius::SMALL))
        .border_1()
        .border_color(tokens.accent.opacity(0.0))
        .text_color(color)
        .cursor(CursorStyle::IBeam)
        .hover(|style| style.bg(tokens.hovered))
        .active(|style| style.bg(tokens.pressed))
        .focus_visible(|style| style.border_color(tokens.accent))
        .child(shown)
}

/// A button that shows what is chosen and opens a menu; `width` in design pixels, or as wide as
/// there is room. A long name goes over that many `lines`.
pub fn picker(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    value: impl Into<SharedString>,
    width: Option<f32>,
    color: Hsla,
    lines: usize,
    cx: &App,
) -> Button {
    let (label, value) = (label.into(), value.into());
    Button::new(id)
        .outline()
        .xsmall()
        .when(lines > 1, |this| this.h(u(16.0 * lines as f32 + 8.0)))
        .map(|this| match width {
            Some(width) => this.w(u(width)),
            None => this.w_full(),
        })
        .accessibility_label(format!("{label}: {value}"))
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(u(4.0))
                .text_size(u(text::SMALL))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .line_height(u(16.0))
                        .map(|this| match lines > 1 {
                            true => this.whitespace_normal().line_clamp(lines).text_ellipsis(),
                            false => this.truncate(),
                        })
                        .text_color(color)
                        .child(value),
                )
                .child(icon("chevron-down", 12.0, cx.tokens().text_tertiary)),
        )
}

/// A quiet button with words on it, in the size of the text around it.
pub fn text_button(
    id: impl Into<ElementId>,
    icon_name: Option<&str>,
    label: impl Into<SharedString>,
    cx: &App,
) -> Button {
    let label = label.into();
    Button::new(id)
        .outline()
        .small()
        .accessibility_label(label.clone())
        .child(
            div()
                .flex()
                .items_center()
                .gap(u(6.0))
                .text_size(u(text::BODY))
                .children(icon_name.map(|name| icon(name, 14.0, cx.tokens().text_secondary)))
                .child(label),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtin_keys;
    use crate::services::headless::{Headless, settle};
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;
    use deck_core::platform::Platform;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn a_tooltip_names_its_key_until_a_shortcut_has_it(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        app.install(cx);
        // The keys that the strips name are letters, which no shortcut can take.
        let key = &builtin_keys::MOVE_CHANNEL_LEFT;
        let shortcut = key.shortcut().unwrap();
        let named = format!("Move  ({})", shortcut.display_for(Platform::current()));
        let tooltips = |cx: &mut TestAppContext| {
            cx.update(|cx| {
                let button = IconToggle::new("move", "arrow-left", "Move").builtin_key(key, cx);
                String::from(button.tooltip())
            })
        };
        assert_eq!(tooltips(cx), named);

        let shortcuts = app.services.shortcuts.clone();
        let owner = shortcuts.owner("test");
        owner.register("one", shortcut, "Something else").unwrap();
        settle(cx, "the shortcut", |_| shortcuts.is_in_force(shortcut));
        assert_eq!(tooltips(cx), "Move");
        owner.unregister("one");
        settle(cx, "the keys", |_| !shortcuts.is_in_force(shortcut));
        assert_eq!(tooltips(cx), named);
    }

    /// Written there, a key would stay in the tooltip when a shortcut has it.
    #[test]
    fn a_strip_takes_the_keys_of_its_tooltips_from_the_list() {
        let source = include_str!("strip.rs");
        let source = source.split("#[cfg(test)]\nmod tests").next().unwrap();
        for key in [
            "MUTE_MONITOR",
            "MUTE_STREAM",
            "TOGGLE_MICROPHONE",
            "LINK_FADERS",
            "SOLO_CHANNEL",
        ] {
            assert!(source.matches(key).count() >= 2, "{key} works and is named");
        }
        for own in [".key(", "  ("] {
            let line = (source.lines()).find(|line| line.trim_start().contains(own));
            assert_eq!(line, None, "a key is written there");
        }
    }
}
