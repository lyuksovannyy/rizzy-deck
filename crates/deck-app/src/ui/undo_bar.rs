use super::{ActionTooltip as _, Named as _, ROW_INSET, icon};
use crate::theme::{ActiveTokens as _, radius, text, u};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::time::Duration;

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// Something that was removed a moment ago, for as long as there is a way back.
pub struct Removed<T> {
    /// What is gone.
    pub what: T,
    _end: Task<()>,
}

impl<T> Removed<T> {
    /// How long the way back is open.
    pub const PATIENCE: Duration = Duration::from_secs(10);

    /// Keeps `what`; `end` is called on the view when the time is over. Dropping this earlier ends
    /// it, too, without the call.
    pub fn new<V: 'static>(
        what: T,
        cx: &mut Context<V>,
        end: impl FnOnce(&mut V, &mut Context<V>) + 'static,
    ) -> Self {
        let end = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Self::PATIENCE).await;
            // Fails when the view is gone, and with it the way back.
            let _ = this.update(cx, end);
        });
        Self { what, _end: end }
    }
}

/// Says at the bottom of a page what was just removed, with the button that brings it back.
///
/// Its parent has to be `relative()`.
#[derive(IntoElement)]
pub struct UndoBar {
    title: SharedString,
    action: Option<(Box<dyn Action>, &'static str)>,
    on_undo: ClickHandler,
    on_close: Option<ClickHandler>,
}

impl UndoBar {
    /// "Removed “name”", or without a name what `kind` says, such as "the item".
    pub fn new(
        name: &str,
        kind: &str,
        on_undo: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        let title = match name.trim() {
            "" => format!("Removed {kind}"),
            name => format!("Removed \u{201c}{name}\u{201d}"),
        };
        Self::titled(title, on_undo)
    }

    /// A bar for something else that can be taken back.
    pub fn titled(
        title: impl Into<SharedString>,
        on_undo: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            title: title.into(),
            action: None,
            on_undo: Box::new(on_undo),
            on_close: None,
        }
    }

    /// The action that does the same, whose keys the tooltip shows, and the context it is in.
    pub fn action(mut self, action: impl Action, context: &'static str) -> Self {
        self.action = Some((Box::new(action), context));
        self
    }

    /// Lets the user close the bar before its time.
    pub fn on_close(
        mut self,
        on_close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_close = Some(Box::new(on_close));
        self
    }
}

impl RenderOnce for UndoBar {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = cx.tokens();
        let bar = div()
            .id("undo-bar")
            .role(Role::Status)
            .aria_label(self.title.clone())
            .test_support()
            .occlude()
            .max_w(relative(0.9))
            .h(u(40.0))
            .flex()
            .items_center()
            .gap(u(8.0))
            .pl(u(ROW_INSET))
            .pr(u(8.0))
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(tokens.outline)
            .bg(tokens.panel)
            .text_size(u(text::BODY))
            .text_color(tokens.text)
            .child(div().min_w_0().truncate().child(self.title))
            .child(
                Button::new("undo-removal")
                    .outline()
                    .small()
                    .named("Undo")
                    .map(|this| match &self.action {
                        Some((action, context)) => {
                            this.tooltip_with_keys("Bring it back", &**action, context, cx)
                        }
                        None => this.tooltip("Bring it back"),
                    })
                    .on_click(self.on_undo),
            )
            .when_some(self.on_close, |this, on_close| {
                this.child(
                    Button::new("close-undo")
                        .ghost()
                        .small()
                        .icon(icon("x", 14.0, tokens.text_secondary))
                        .accessibility_label("Close")
                        .tooltip("Close")
                        .on_click(on_close),
                )
            });
        div()
            .absolute()
            .left_0()
            .right_0()
            .bottom(u(12.0))
            .flex()
            .justify_center()
            .child(bar)
    }
}
