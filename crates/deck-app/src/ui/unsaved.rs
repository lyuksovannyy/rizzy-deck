use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::Cell;
use std::rc::Rc;

/// Does something about what is not saved.
pub type Act = Rc<dyn Fn(&mut Window, &mut App)>;

/// Something the user has changed and not saved, which is about to be left.
#[derive(Clone)]
pub struct Unsaved {
    /// What it is, and what becomes of it.
    pub text: SharedString,
    /// Saves it, with the title of the button. It goes on in the background. `None` where that is impossible.
    pub save: Option<(SharedString, Act)>,
    /// Gives the changes up.
    pub discard: Act,
}

/// How something unsaved was left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Left {
    /// It is being saved.
    Saving,
    /// It is gone.
    Discarded,
}

impl Unsaved {
    /// Asks what to do about it, and goes on with `then` unless the user stays.
    pub fn ask(
        self,
        window: &mut Window,
        cx: &mut App,
        then: impl Fn(Left, &mut Window, &mut App) + 'static,
    ) {
        let then = Rc::new(then);
        let Self {
            text,
            save,
            discard,
        } = self;
        let kept = then.clone();
        let discard: Act = Rc::new(move |window, cx| {
            discard(window, cx);
            kept(Left::Discarded, window, cx);
        });
        let save = save.map(|(title, save)| {
            let save: Act = Rc::new(move |window, cx| {
                save(window, cx);
                then(Left::Saving, window, cx);
            });
            (title, save)
        });
        choose(
            "Save your changes?",
            text,
            ("Don\u{2019}t save".into(), discard),
            save,
            window,
            cx,
        );
    }
}

/// A question with two ways to go on beside Cancel: one that loses something, and the one that Enter takes.
/// Without the second one Enter does nothing.
pub fn choose(
    title: impl Into<SharedString>,
    text: impl Into<SharedString>,
    (loses, lose): (SharedString, Act),
    main: Option<(SharedString, Act)>,
    window: &mut Window,
    cx: &mut App,
) {
    let (title, text) = (title.into(), text.into());
    // Whoever asks twice gets one question.
    window.close_all_dialogs(cx);
    // The button that Enter takes has the keyboard. Cancel would get it otherwise.
    let focus = main.is_some().then(|| cx.focus_handle());
    let focused = Cell::new(false);
    window.open_alert_dialog(cx, move |dialog, window, cx| {
        if let Some(focus) = &focus
            && !focused.replace(true)
        {
            focus.focus(window, cx);
        }
        let lose = lose.clone();
        let close = |act: Act| {
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                window.close_dialog(cx);
                act(window, cx);
            }
        };
        let footer = DialogFooter::new()
            .child(
                Button::new("stay")
                    .label("Cancel")
                    .on_click(|_, window, cx| window.close_dialog(cx)),
            )
            .child(
                Button::new("leave")
                    .danger()
                    .label(loses.clone())
                    .on_click(close(lose)),
            )
            .children(main.clone().map(|(title, act)| {
                Button::new("save-first")
                    .primary()
                    .label(title)
                    .when_some(focus.as_ref(), |button, focus| button.track_focus(focus))
                    .on_click(close(act))
            }));
        let on_enter = main.clone().map(|(_, act)| act);
        dialog
            .title(title.clone())
            .description(text.clone())
            .footer(footer)
            .on_ok(move |_, window, cx| match &on_enter {
                Some(act) => {
                    let act = act.clone();
                    // After the dialog is closed: this may open another one.
                    window.defer(cx, move |window, cx| act(window, cx));
                    true
                }
                None => false,
            })
    });
}
