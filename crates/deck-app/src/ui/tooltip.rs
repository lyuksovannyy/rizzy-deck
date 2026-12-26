use crate::builtin_keys::{self, Where};
use crate::{keys, unused_keys};
use deck_core::platform::Platform;
use gpui_kit::component::button::Button;
use gpui_kit::{
    Action, AnyTooltip, AnyView, App, DispatchPhase, HitboxBehavior, KeyContext, LongPressEvent,
    MouseDownEvent, MouseMoveEvent, ParentElement, Pixels, Point, ScrollEvent, SharedString,
    StatefulInteractiveElement, Styled as _, Task, TouchPhase, Window, canvas,
};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

/// A tooltip with the keys of an action.
pub trait ActionTooltip {
    /// Shows the keys that are bound to the action in this key context, unless a shortcut of the user
    /// [has them](builtin_keys). The Kit's `tooltip_with_action` would show them all the same.
    fn tooltip_with_keys(
        self,
        text: impl Into<SharedString>,
        action: &dyn Action,
        context: &str,
        cx: &App,
    ) -> Self;
}

impl ActionTooltip for Button {
    fn tooltip_with_keys(
        self,
        text: impl Into<SharedString>,
        action: &dyn Action,
        context: &str,
        cx: &App,
    ) -> Self {
        match keys_that_work(action, context, cx) {
            Shown::First => self.tooltip_with_action(text, action, Some(context)),
            // The Kit would show the first one.
            Shown::Other(keys) => self.tooltip(format!("{} ({keys})", text.into())),
            Shown::None => self.tooltip(text),
        }
    }
}

/// Which keys of an action a tooltip names.
#[derive(Debug, PartialEq, Eq)]
enum Shown {
    /// Those that the Kit takes, if there are any.
    First,
    /// These, because the user's shortcuts have the ones before.
    Other(String),
    /// None that work.
    None,
}

fn keys_that_work(action: &dyn Action, context: &str, cx: &App) -> Shown {
    let place = Where::of_context(context);
    let context = KeyContext::parse(context).ok();
    let bindings = cx.key_bindings();
    let bindings = bindings.borrow();
    // The last one that was bound goes first.
    let here = bindings.bindings_for_action(action).rev();
    let here = here.filter(|binding| match (binding.predicate(), &context) {
        (Some(predicate), Some(context)) => predicate.eval(std::slice::from_ref(context)),
        (Some(_), None) => false,
        (None, _) => true,
    });
    let mut shown = Shown::First;
    for binding in here {
        let [stroke] = binding.keystrokes() else {
            continue;
        };
        let Some(shortcut) = keys::shortcut_of(stroke.inner()) else {
            continue;
        };
        if !builtin_keys::is_taken_at(shortcut, place, cx) {
            return match shown {
                Shown::First => Shown::First,
                _ => Shown::Other(shortcut.display_for(Platform::current())),
            };
        }
        shown = Shown::None;
    }
    shown
}

/// How long the pointer rests before a tooltip shows, as long as GPUI and the Kit wait.
const SHOW_DELAY: Duration = Duration::from_millis(500);

/// A tooltip that a key press without a use leaves alone.
pub trait SteadyTooltip: StatefulInteractiveElement + ParentElement + Sized {
    /// Shows this beside the pointer while it rests on the element. Use it instead of GPUI's
    /// `tooltip`, which loses its tooltip in the frame that is drawn before anybody can say that a
    /// key press was for nothing; see [`unused_keys`]. The Kit's controls keep theirs.
    ///
    /// Call it before adding children that have a tooltip of their own, or this one covers them.
    fn steady_tooltip(self, build: impl Fn(&mut Window, &mut App) -> AnyView + 'static) -> Self {
        let build = Rc::new(build);
        self.child(
            canvas(
                |bounds, window, _| {
                    let tip = window.with_global_id("tooltip".into(), |id, window| {
                        window.with_element_state(id, |tip: Option<SharedTip>, _| {
                            let tip = tip.unwrap_or_default();
                            (tip.clone(), tip)
                        })
                    });
                    let shown = tip.borrow().shown.clone();
                    if let Some((view, mouse_position)) = shown {
                        let tip = tip.clone();
                        window.set_tooltip(AnyTooltip {
                            view,
                            mouse_position,
                            check_visible_and_update: Rc::new(move |_, window, cx| {
                                let mut tip = tip.borrow_mut();
                                let stays = tip.is_touched
                                    || (bounds.contains(&window.mouse_position())
                                        && !unused_keys::is_used_with_keyboard(window, cx));
                                if !stays {
                                    tip.shown = None;
                                }
                                stays
                            }),
                        });
                    }
                    (tip, window.insert_hitbox(bounds, HitboxBehavior::Normal))
                },
                move |_, (tip, hitbox), window, _| {
                    let (moved, pressed) = (tip.clone(), tip.clone());
                    let (scrolled, touched) = (tip.clone(), tip);
                    let (over, shows) = (hitbox.clone(), build.clone());
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                        if event.pressed_button.is_some() || !over.is_hovered(window) {
                            Tip::hide(&moved, window);
                        } else if phase == DispatchPhase::Bubble {
                            Tip::show_soon(&moved, &shows, window, cx);
                        }
                    });
                    window.on_mouse_event(move |_: &MouseDownEvent, _, window, _| {
                        Tip::hide(&pressed, window);
                    });
                    // What is under the pointer moves away.
                    window.on_mouse_event(move |_: &ScrollEvent, _, window, _| {
                        Tip::hide(&scrolled, window);
                    });
                    window.on_mouse_event(move |event: &LongPressEvent, phase, window, cx| {
                        if phase != DispatchPhase::Bubble {
                            return;
                        }
                        let is_touched = touched.borrow().is_touched;
                        match event.phase {
                            TouchPhase::Started
                                if !window.default_prevented() && hitbox.is_hovered(window) =>
                            {
                                Tip::show(&touched, &*build, window, cx);
                                touched.borrow_mut().is_touched = true;
                                window.prevent_default();
                                cx.stop_propagation();
                            }
                            TouchPhase::Ended | TouchPhase::Cancelled if is_touched => {
                                touched.borrow_mut().is_touched = false;
                                Tip::hide(&touched, window);
                                cx.stop_propagation();
                            }
                            _ => {}
                        }
                    });
                },
            )
            .absolute()
            .inset_0(),
        )
    }
}

impl<E: StatefulInteractiveElement + ParentElement> SteadyTooltip for E {}

type SharedTip = Rc<RefCell<Tip>>;

/// The tooltip of one element, from frame to frame.
#[derive(Default)]
struct Tip {
    /// The pointer rests there, but not long enough yet.
    waiting: Option<Task<()>>,
    /// What shows, and where the pointer was then.
    shown: Option<(AnyView, Point<Pixels>)>,
    /// Whether a finger holds it.
    is_touched: bool,
}

impl Tip {
    fn hide(this: &SharedTip, window: &mut Window) {
        let mut tip = this.borrow_mut();
        if tip.is_touched {
            return;
        }
        tip.waiting = None;
        if tip.shown.take().is_some() {
            window.refresh();
        }
    }

    fn show_soon<B>(this: &SharedTip, build: &Rc<B>, window: &mut Window, cx: &mut App)
    where
        B: Fn(&mut Window, &mut App) -> AnyView + 'static,
    {
        let mut tip = this.borrow_mut();
        if tip.waiting.is_some() || tip.shown.is_some() {
            return;
        }
        // It ends together with the element.
        let (weak, build) = (Rc::downgrade(this), build.clone());
        tip.waiting = Some(window.spawn(cx, async move |cx| {
            cx.background_executor().timer(SHOW_DELAY).await;
            // Fails when the window is gone.
            let _ = cx.update(|window, cx| {
                if let Some(tip) = weak.upgrade() {
                    Self::show(&tip, &*build, window, cx);
                }
            });
        }));
    }

    fn show(
        this: &SharedTip,
        build: &dyn Fn(&mut Window, &mut App) -> AnyView,
        window: &mut Window,
        cx: &mut App,
    ) {
        let view = build(window, cx);
        let mut tip = this.borrow_mut();
        tip.waiting = None;
        tip.shown = Some((view, window.mouse_position()));
        window.refresh();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::headless::{Headless, settle};
    use crate::services::{OnConflict, ShortcutOwner};
    use gpui_kit::{TestAppContext, actions};

    actions!(tooltip_tests, [Redo, NewChat]);

    #[gpui_kit::test]
    fn a_tooltip_names_the_keys_that_still_work(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        app.install(cx);
        cx.update(|cx| {
            cx.bind_keys([
                builtin_keys::REDO_MACRO.bind(Redo, Some("Macros"), cx),
                builtin_keys::REDO_MACRO_TOO.bind(Redo, Some("Macros"), cx),
                // Another place is none of its business.
                builtin_keys::SHOW_DETAILS.bind(Redo, Some("Palette"), cx),
                builtin_keys::NEW_CHAT.bind(NewChat, Some("Ai"), cx),
            ]);
        });
        let shortcuts = app.services.shortcuts.clone();
        let redo = |cx: &mut TestAppContext| cx.update(|cx| keys_that_work(&Redo, "Macros", cx));
        let bind = |owner: &ShortcutOwner, id: &str, text: &str, cx: &mut TestAppContext| {
            let keys = keys::parse(text).unwrap();
            owner.register(id, keys, "Something else").unwrap();
            settle(cx, "the shortcut", |_| shortcuts.is_in_force(keys));
        };
        let free = |text: &str, cx: &mut TestAppContext| {
            let keys = keys::parse(text).unwrap();
            settle(cx, "the keys", |_| !shortcuts.is_in_force(keys));
        };
        let name = |text: &str| {
            let keys = keys::parse(text).unwrap();
            Shown::Other(keys.display_for(Platform::current()))
        };
        let owner = shortcuts.owner("test");

        assert_eq!(redo(cx), Shown::First);
        bind(&owner, "details", "Mod+D", cx);
        assert_eq!(redo(cx), Shown::First);
        bind(&owner, "y", "Mod+Y", cx);
        assert_eq!(redo(cx), name("Mod+Shift+Z"));
        bind(&owner, "z", "Mod+Shift+Z", cx);
        assert_eq!(redo(cx), Shown::None);
        owner.unregister("y");
        free("Mod+Y", cx);
        assert_eq!(redo(cx), Shown::First);

        // The command does what the key does.
        let new_chat = |cx: &mut TestAppContext| cx.update(|cx| keys_that_work(&NewChat, "Ai", cx));
        let keys = keys::parse("Mod+N").unwrap();
        shortcuts
            .bind(&"ai.new_chat".into(), Some(keys), OnConflict::Refuse)
            .unwrap();
        settle(cx, "the command", |_| shortcuts.is_in_force(keys));
        assert_eq!(new_chat(cx), Shown::First);
        shortcuts
            .bind(&"ai.new_chat".into(), None, OnConflict::Refuse)
            .unwrap();
        free("Mod+N", cx);
        bind(&owner, "n", "Mod+N", cx);
        assert_eq!(new_chat(cx), Shown::None);
    }
}
