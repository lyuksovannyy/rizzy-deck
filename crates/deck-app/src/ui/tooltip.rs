//! When tooltips show and what they say.
//!
//! The first tooltip shows after the pointer has rested on something for [`SHOW_DELAY`]. That begins a
//! run: whatever has a tooltip shows it at once, until none has shown for [`RUN_GAP`]. A scroll and a
//! key with a use end the run, because the pointer no longer goes from one tooltip to the next.
//!
//! There are two kinds of tooltips: those of [`SteadyTooltip`], and those that the Kit's controls
//! bring along, which a [`TooltipOverlay`] in each window shows. Both read the delay from the Kit's
//! [`TooltipDefaults`], which is zero during a run, and both hold a [`Showing`] while they show. The
//! run is one for all windows, as there is one pointer: it goes on from the main window to a popup.
//!
//! Tooltips inside the views of extensions are drawn by Native Shell, with a timing of its own.

use crate::builtin_keys::{self, Where};
use crate::{keys, unused_keys};
use deck_core::flume;
use deck_core::platform::Platform;
use gpui_kit::base::animation::{EffectTransition, ease_out_cubic};
use gpui_kit::base::{Root, RootPlugin, TooltipDefaults, TooltipOverlay, TooltipTransition};
use gpui_kit::component::button::Button;
use gpui_kit::{
    Action, AnyElement, AnyTooltip, AnyView, App, Context, DispatchPhase, ElementId, Global,
    HitboxBehavior, IntoElement, KeyContext, LongPressEvent, MouseDownEvent, MouseExitEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, Render, ScrollEvent, SharedString,
    StatefulInteractiveElement, Styled as _, Task, TouchPhase, WeakEntity, Window, WindowId,
    canvas, div, px,
};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

/// How long the pointer rests on something before the first tooltip shows.
pub const SHOW_DELAY: Duration = Duration::from_millis(300);

/// How long after the last tooltip the next one still shows at once.
pub const RUN_GAP: Duration = Duration::from_secs(1);

/// The delay while a mouse button is held, as when a fader is dragged across the controls beside it.
/// Nobody holds it for as long as this, and the Kit has no switch for its tooltips.
const HELD_DELAY: Duration = Duration::from_secs(24 * 60 * 60);

/// How long a tooltip of the Kit stays when the pointer has left. Not zero: for a key press without a
/// use the Kit begins to hide its tooltip and takes that back in the next frame, see [`unused_keys`].
const KIT_LINGER: Duration = Duration::from_millis(40);

/// As long as the Kit's own.
const ENTER_DURATION: Duration = Duration::from_millis(150);

/// Gives the tooltips of every window that is opened from now on their timing.
pub(crate) fn install(cx: &mut App) {
    Timing::follow(cx);
    Root::register_plugin::<Watch>(cx, |_, _| Watch);
    cx.observe_new(|overlay: &mut TooltipOverlay, window, cx| {
        let Some(window) = window else {
            return;
        };
        let shown = Rc::new(RefCell::new(None));
        // The Kit does not tell what its overlay shows, but asks for a look whenever it draws it.
        *overlay = TooltipOverlay::new().render_with(kit_look(shown.clone()));
        // It shows another one or none. If there is another one, it is drawn next.
        cx.observe_self(move |_, _| drop(shown.take())).detach();
        let (id, this) = (window.window_handle().window_id(), cx.weak_entity());
        cx.default_global::<Timing>().overlays.insert(id, this);
        cx.on_release(move |_, cx| {
            cx.default_global::<Timing>().overlays.remove(&id);
        })
        .detach();
    })
    .detach();
}

/// Hides the tooltips of a window, and lets the next one wait again.
pub(crate) fn dismiss(window: &mut Window, cx: &mut App) {
    let id = window.window_handle().window_id();
    let timing = cx.default_global::<Timing>();
    timing.showing = None;
    timing.run = None;
    let is_here = |tip: &mut (WindowId, Weak<_>)| tip.0 == id;
    let tips: Vec<_> = timing.tips.extract_if(.., is_here).collect();
    Timing::follow(cx);
    hide_kit(window, cx);
    for (_, tip) in tips {
        if let Some(tip) = tip.upgrade() {
            Tip::dismiss(&tip, window);
        }
    }
}

/// Hides the tooltip of a control of the Kit in this window.
fn hide_kit(window: &Window, cx: &mut App) {
    let overlays = &cx.default_global::<Timing>().overlays;
    let overlay = overlays.get(&window.window_handle().window_id());
    if let Some(overlay) = overlay.and_then(WeakEntity::upgrade) {
        overlay.update(cx, |overlay, cx| overlay.hide(cx));
    }
}

/// Whether tooltips show at once.
fn is_run(cx: &App) -> bool {
    (cx.try_global::<Timing>()).is_some_and(|timing| timing.run.is_some())
}

/// Whether a mouse button is held.
pub(super) fn is_button_held(cx: &App) -> bool {
    (cx.try_global::<Timing>()).is_some_and(|timing| timing.is_held)
}

/// Kept for as long as a tooltip shows, also by a window that closes with it.
type Showing = flume::Sender<()>;

#[derive(Default)]
struct Timing {
    /// What the tooltips that show now hold.
    showing: Option<flume::WeakSender<()>>,
    /// The run. Ends it when they have been gone for long enough.
    run: Option<Task<()>>,
    /// Whether a mouse button is held.
    is_held: bool,
    overlays: HashMap<WindowId, WeakEntity<TooltipOverlay>>,
    /// The other tooltips that show or are about to, and where.
    tips: Vec<(WindowId, Weak<RefCell<Tip>>)>,
}

impl Global for Timing {}

impl Timing {
    /// A tooltip shows from now on, so the others need not wait.
    fn show(cx: &mut App) -> Showing {
        let timing = cx.default_global::<Self>();
        if let Some(showing) = timing.showing.as_ref().and_then(|it| it.upgrade()) {
            return showing;
        }
        let (showing, gone) = flume::bounded::<()>(1);
        timing.showing = Some(showing.downgrade());
        let run = cx.spawn(async move |cx| {
            // Nothing is ever sent: this ends with the last of the senders.
            let _ = gone.recv_async().await;
            cx.background_executor().timer(RUN_GAP).await;
            cx.update(|cx| {
                cx.default_global::<Self>().run = None;
                Self::follow(cx);
            });
        });
        cx.default_global::<Self>().run = Some(run);
        Self::follow(cx);
        showing
    }

    /// Tells the Kit how long its tooltips wait from now on.
    fn follow(cx: &mut App) {
        let timing = cx.default_global::<Self>();
        let delay = match (timing.is_held, timing.run.is_some()) {
            (true, _) => HELD_DELAY,
            (false, true) => Duration::ZERO,
            (false, false) => SHOW_DELAY,
        };
        TooltipDefaults::new()
            .with_show_delay(delay)
            .with_grace_period(KIT_LINGER)
            .install(cx);
    }

    /// Notes whether a mouse button is held.
    fn hold(is_held: bool, cx: &mut App) {
        let timing = cx.default_global::<Self>();
        if std::mem::replace(&mut timing.is_held, is_held) != is_held {
            Self::follow(cx);
        }
    }

    fn watch(tip: &SharedTip, window: &Window, cx: &mut App) {
        let tips = &mut cx.default_global::<Self>().tips;
        tips.retain(|(_, other)| {
            (other.upgrade())
                .is_some_and(|other| !Rc::ptr_eq(&other, tip) && other.borrow().is_on())
        });
        tips.push((window.window_handle().window_id(), Rc::downgrade(tip)));
    }
}

/// How a tooltip of the Kit looks: as the Kit draws it, but only the first of a run comes with a
/// movement. The others are there at once.
fn kit_look(
    shown: Rc<RefCell<Option<Showing>>>,
) -> impl Fn(AnyView, TooltipTransition, &mut Window, &mut App) -> AnyElement {
    let first = Cell::new(None);
    move |view, transition, _, cx| {
        let (TooltipTransition::Enter { epoch } | TooltipTransition::Switch { epoch, .. }) =
            transition;
        if shown.borrow().is_none() {
            if !is_run(cx) {
                first.set(Some(epoch));
            }
            *shown.borrow_mut() = Some(Timing::show(cx));
        }
        let view = div().child(view);
        if first.get() != Some(epoch) {
            return view.into_any_element();
        }
        EffectTransition::new(ENTER_DURATION)
            .ease(ease_out_cubic)
            .slide_y(px(4.0), px(0.0))
            .fade(0.0, 1.0)
            .apply(view, ElementId::from(("tooltip-enter", epoch)))
            .into_any_element()
    }
}

/// Hides the tooltips of a window when something scrolls, as what is under the pointer moves away, and
/// keeps those of the Kit's controls away while a mouse button is held.
struct Watch;

impl RootPlugin for Watch {
    fn has_open_layers(&self, _: &App) -> bool {
        false
    }
}

impl Render for Watch {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        canvas(
            |_, _, _| {},
            |_, (), window, _| {
                window.on_mouse_event(|_: &ScrollEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        dismiss(window, cx);
                    }
                });
                // Before the controls hear of it.
                window.on_mouse_event(|_: &MouseDownEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        Timing::hold(true, cx);
                        hide_kit(window, cx);
                    }
                });
                window.on_mouse_event(|event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        // Also after a release that no window heard of.
                        Timing::hold(event.pressed_button.is_some(), cx);
                    }
                });
                window.on_mouse_event(|_: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        Timing::hold(false, cx);
                    }
                });
            },
        )
        .size_0()
    }
}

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

/// A tooltip that a key press without a use leaves alone.
pub trait SteadyTooltip: StatefulInteractiveElement + ParentElement + Sized {
    /// Shows this beside the pointer while it rests on the element. Use it instead of GPUI's
    /// `tooltip`, which loses its tooltip in the frame that is drawn before anybody can say that a
    /// key press was for nothing; see [`unused_keys`]. It would not know of the others, either. The
    /// Kit's controls keep theirs.
    ///
    /// Once a press, a scroll or a key took it away, it stays away until the pointer leaves.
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
                                    tip.showing = None;
                                }
                                stays
                            }),
                        });
                    }
                    (tip, window.insert_hitbox(bounds, HitboxBehavior::Normal))
                },
                move |_, (tip, hitbox), window, _| {
                    let (moved, pressed) = (tip.clone(), tip.clone());
                    let (left, touched) = (tip.clone(), tip);
                    let (over, on) = (hitbox.clone(), hitbox.clone());
                    let shows = build.clone();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                        if !over.is_hovered(window) {
                            Tip::leave(&moved, window);
                        } else if event.pressed_button.is_some() {
                            Tip::hide(&moved, window);
                        } else if phase == DispatchPhase::Bubble {
                            Tip::show_soon(&moved, &shows, window, cx);
                        }
                    });
                    window.on_mouse_event(move |_: &MouseExitEvent, _, window, _| {
                        Tip::leave(&left, window);
                    });
                    window.on_mouse_event(move |_: &MouseDownEvent, _, window, _| {
                        match on.is_hovered(window) {
                            true => Tip::dismiss(&pressed, window),
                            false => Tip::hide(&pressed, window),
                        }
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
                                touched.borrow_mut().is_touched = true;
                                Tip::show(&touched, &*build, window, cx);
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
    /// Held while it shows for the pointer.
    showing: Option<Showing>,
    /// Whether it stays away until the pointer leaves.
    is_dismissed: bool,
    /// Whether a finger holds it.
    is_touched: bool,
}

impl Tip {
    /// Whether it shows or is about to.
    fn is_on(&self) -> bool {
        self.waiting.is_some() || self.shown.is_some()
    }

    fn leave(this: &SharedTip, window: &mut Window) {
        this.borrow_mut().is_dismissed = false;
        Self::hide(this, window);
    }

    fn dismiss(this: &SharedTip, window: &mut Window) {
        this.borrow_mut().is_dismissed = true;
        Self::hide(this, window);
    }

    fn hide(this: &SharedTip, window: &mut Window) {
        let mut tip = this.borrow_mut();
        if tip.is_touched {
            return;
        }
        tip.waiting = None;
        tip.showing = None;
        if tip.shown.take().is_some() {
            window.refresh();
        }
    }

    fn show_soon<B>(this: &SharedTip, build: &Rc<B>, window: &mut Window, cx: &mut App)
    where
        B: Fn(&mut Window, &mut App) -> AnyView + 'static,
    {
        if this.borrow().is_on() || this.borrow().is_dismissed {
            return;
        }
        Timing::watch(this, window, cx);
        if is_run(cx) {
            return Self::show(this, &**build, window, cx);
        }
        // It ends together with the element.
        let (weak, build) = (Rc::downgrade(this), build.clone());
        this.borrow_mut().waiting = Some(window.spawn(cx, async move |cx| {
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
        // A finger goes nowhere else.
        let showing = (!this.borrow().is_touched).then(|| Timing::show(cx));
        let mut tip = this.borrow_mut();
        tip.showing = showing;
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
    use gpui_kit::component::tooltip::Tooltip;
    use gpui_kit::{
        AnyWindowHandle, AppContext as _, Bounds, FocusHandle, GestureTuning,
        InteractiveElement as _, KeyBinding, KeyDownEvent, Keystroke, MouseButton, PlatformInput,
        TestAppContext, TouchEvent, TouchId, WindowBounds, WindowOptions, actions, point, size,
    };

    actions!(tooltip_tests, [Redo, NewChat, Act]);

    /// How far apart the elements of a [`Row`] are.
    const STEP: f32 = 200.0;
    /// Where the row is, and how high.
    const TOP: f32 = 200.0;
    const HEIGHT: f32 = 24.0;

    /// Two things with a steady tooltip, two buttons of the Kit, and nothing in the places between
    /// and below.
    struct Row(FocusHandle);

    const STEADY: usize = 0;
    const STEADY_TOO: usize = 1;
    const KIT: usize = 2;
    const KIT_TOO: usize = 3;
    const NONE: [usize; 0] = [];
    const ALL: [usize; 4] = [STEADY, STEADY_TOO, KIT, KIT_TOO];

    impl Render for Row {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let place = |index: usize| {
                (div().absolute().top(px(TOP)).left(px(index as f32 * STEP)))
                    .w(px(100.0))
                    .h(px(HEIGHT))
            };
            let steady = [STEADY, STEADY_TOO].map(|index| {
                place(index)
                    .id(("steady", index))
                    .steady_tooltip(|window, cx| Tooltip::new("Tip").build(window, cx))
            });
            let kit = [KIT, KIT_TOO].map(|index| {
                place(index).child(Button::new(("kit", index)).label("Button").tooltip("Tip"))
            });
            div()
                .size_full()
                .track_focus(&self.0)
                .on_action(|_: &Act, _, _| {})
                // A view that reads its keys itself.
                .on_key_down(|event, _, cx| {
                    if event.keystroke.key == "k" {
                        cx.stop_propagation();
                    }
                })
                .children(steady)
                .children(kit)
        }
    }

    struct Hand<'a> {
        cx: &'a mut TestAppContext,
        window: AnyWindowHandle,
        _app: Headless,
        _folder: tempfile::TempDir,
    }

    impl<'a> Hand<'a> {
        fn new(cx: &'a mut TestAppContext) -> Self {
            let folder = tempfile::tempdir().unwrap();
            let app = Headless::start(folder.path()).unwrap();
            app.install(cx);
            cx.update(|cx| {
                // The first frame of the Kit's movement is empty.
                cx.set_reduce_motion(true);
                cx.bind_keys([
                    KeyBinding::new("ctrl-j", Act, None),
                    KeyBinding::new("f8", Act, None),
                ]);
            });
            let window = Self::open(cx);
            Self {
                cx,
                window,
                _app: app,
                _folder: folder,
            }
        }

        fn open(cx: &mut TestAppContext) -> AnyWindowHandle {
            let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(900.0), px(400.0)));
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            };
            let opening = cx.update(|cx| {
                gpui_kit::open_window(options, cx, |window, cx| {
                    let focus = cx.focus_handle();
                    window.focus(&focus, cx);
                    cx.new(|_| Row(focus))
                })
            });
            let window = cx.foreground_executor().block_test(opening).unwrap();
            cx.run_until_parked();
            window.0
        }

        fn send(&mut self, event: PlatformInput) {
            (self.cx)
                .update_window(self.window, |_, window, cx| {
                    window.draw(cx).clear(cx);
                    window.dispatch_event(event, cx);
                })
                .unwrap();
            self.cx.run_until_parked();
        }

        fn move_to(&mut self, x: f32, y: f32) {
            self.send(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(px(x), px(y)),
                ..Default::default()
            }));
        }

        fn hover(&mut self, index: usize) {
            self.move_to(index as f32 * STEP + 30.0, TOP + 10.0);
        }

        /// To where nothing has a tooltip.
        fn leave(&mut self) {
            self.move_to(30.0, 350.0);
        }

        fn press_key(&mut self, key: &'static str) {
            self.send(PlatformInput::KeyDown(KeyDownEvent {
                keystroke: Keystroke::parse(key).unwrap(),
                is_held: false,
                prefer_character_input: false,
            }));
        }

        fn wait(&mut self, time: Duration) {
            self.cx.executor().advance_clock(time);
            self.cx.run_until_parked();
        }

        /// The elements whose tooltips are on the screen.
        fn shown(&mut self) -> Vec<usize> {
            let mut shown = (self.cx)
                .update_window(self.window, |_, window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                    let scale = window.scale_factor();
                    (window.painted_quads().into_iter())
                        .map(|quad| quad.bounds.map(|it| it.0 / scale))
                        // Only a tooltip is as small as this and not in the row.
                        .filter(|quad| (20.0..150.0).contains(&quad.size.width))
                        .filter(|quad| (10.0..60.0).contains(&quad.size.height))
                        .filter(|quad| {
                            let middle = quad.center().y;
                            !(TOP..TOP + HEIGHT + 8.0).contains(&middle)
                        })
                        .map(|quad| (quad.origin.x / STEP) as usize)
                        .collect::<Vec<_>>()
                })
                .unwrap();
            self.cx.run_until_parked();
            shown.dedup();
            shown
        }

        /// Rests the pointer on something until its tooltip shows.
        fn begin(&mut self, index: usize) {
            self.leave();
            self.wait(RUN_GAP);
            self.hover(index);
            self.wait(SHOW_DELAY);
            assert_eq!(self.shown(), [index]);
        }

        #[track_caller]
        fn assert_waits(&mut self, index: usize) {
            self.hover(index);
            assert_eq!(self.shown(), NONE, "{index} at once");
            self.wait(SHOW_DELAY - Duration::from_millis(1));
            assert_eq!(self.shown(), NONE, "{index} too early");
            self.wait(Duration::from_millis(1));
            assert_eq!(self.shown(), [index]);
        }
    }

    const SOON: Duration = Duration::from_millis(1);

    #[gpui_kit::test]
    fn the_first_tooltip_waits_and_the_next_ones_do_not(cx: &mut TestAppContext) {
        let mut hand = Hand::new(cx);
        for first in ALL {
            hand.leave();
            hand.wait(RUN_GAP);
            hand.assert_waits(first);
            // However long it shows.
            hand.wait(RUN_GAP * 5);
            for next in [KIT, STEADY, STEADY_TOO, KIT_TOO, KIT, KIT_TOO, STEADY] {
                hand.hover(next);
                // That of the Kit goes a moment after the pointer.
                hand.wait(KIT_LINGER);
                assert_eq!(hand.shown(), [next], "after {first}");
            }
        }
    }

    #[gpui_kit::test]
    fn a_tooltip_of_a_run_is_there_in_the_next_frame(cx: &mut TestAppContext) {
        let mut hand = Hand::new(cx);
        for (first, next) in [(STEADY, STEADY_TOO), (KIT, KIT_TOO), (STEADY, KIT)] {
            hand.begin(first);
            hand.hover(next);
            assert_eq!(hand.shown(), [next]);
        }
    }

    #[gpui_kit::test]
    fn a_run_ends_without_tooltips(cx: &mut TestAppContext) {
        let mut hand = Hand::new(cx);
        for (first, next) in [(STEADY, KIT), (KIT, STEADY), (KIT, KIT), (STEADY, STEADY)] {
            hand.begin(first);
            hand.leave();
            hand.wait(KIT_LINGER);
            assert_eq!(hand.shown(), NONE, "it goes with the pointer");
            hand.wait(RUN_GAP - KIT_LINGER - SOON);
            hand.hover(next);
            assert_eq!(hand.shown(), [next], "within the gap");
            hand.leave();
            hand.wait(KIT_LINGER + RUN_GAP);
            hand.assert_waits(next);
        }
    }

    #[gpui_kit::test]
    fn a_pointer_on_its_way_shows_nothing(cx: &mut TestAppContext) {
        let mut hand = Hand::new(cx);
        for index in ALL.into_iter().chain(ALL) {
            hand.hover(index);
            hand.wait(SHOW_DELAY - SOON);
            assert_eq!(hand.shown(), NONE);
        }
        hand.leave();
        hand.wait(RUN_GAP);
        assert_eq!(hand.shown(), NONE);
        hand.assert_waits(STEADY);
    }

    #[gpui_kit::test]
    fn a_press_hides_a_tooltip_until_the_pointer_leaves(cx: &mut TestAppContext) {
        let mut hand = Hand::new(cx);
        for index in [STEADY, KIT] {
            hand.begin(index);
            let position = point(px(index as f32 * STEP + 30.0), px(TOP + 10.0));
            hand.send(PlatformInput::MouseDown(MouseDownEvent {
                position,
                button: MouseButton::Left,
                click_count: 1,
                ..Default::default()
            }));
            assert_eq!(hand.shown(), NONE);
            hand.send(PlatformInput::MouseUp(MouseUpEvent {
                position,
                button: MouseButton::Left,
                click_count: 1,
                ..Default::default()
            }));
            hand.move_to(index as f32 * STEP + 32.0, TOP + 10.0);
            assert_eq!(
                hand.shown(),
                NONE,
                "{index} does not come back under the pointer"
            );
            // The run goes on.
            hand.hover(index + 1);
            assert_eq!(hand.shown(), [index + 1]);
            hand.hover(index);
            hand.wait(KIT_LINGER);
            assert_eq!(hand.shown(), [index]);
        }
    }

    /// As when a fader is moved across the buttons beside it.
    #[gpui_kit::test]
    fn nothing_shows_while_a_button_is_held(cx: &mut TestAppContext) {
        let mut hand = Hand::new(cx);
        for first in [STEADY, KIT] {
            hand.begin(first);
            let position = point(px(30.0), px(350.0));
            hand.leave();
            hand.send(PlatformInput::MouseDown(MouseDownEvent {
                position,
                button: MouseButton::Left,
                click_count: 1,
                ..Default::default()
            }));
            assert_eq!(hand.shown(), NONE);
            for index in ALL {
                hand.send(PlatformInput::MouseMove(MouseMoveEvent {
                    position: point(px(index as f32 * STEP + 30.0), px(TOP + 10.0)),
                    pressed_button: Some(MouseButton::Left),
                    ..Default::default()
                }));
                assert_eq!(hand.shown(), NONE, "{index}");
            }
            hand.wait(SHOW_DELAY);
            assert_eq!(hand.shown(), NONE);
            hand.send(PlatformInput::MouseUp(MouseUpEvent {
                position: point(px(KIT_TOO as f32 * STEP + 30.0), px(TOP + 10.0)),
                button: MouseButton::Left,
                click_count: 1,
                ..Default::default()
            }));
            // The run goes on.
            for index in [KIT, STEADY] {
                hand.hover(index);
                hand.wait(KIT_LINGER);
                assert_eq!(hand.shown(), [index]);
            }
        }
    }

    /// A key in one window is about the tooltips there.
    #[gpui_kit::test]
    fn a_key_in_another_window_leaves_a_tooltip_alone(cx: &mut TestAppContext) {
        let mut hand = Hand::new(cx);
        let first = hand.window;
        let second = Hand::open(hand.cx);
        for index in [STEADY, KIT] {
            hand.window = first;
            hand.begin(index);
            hand.window = second;
            hand.press_key("ctrl-j");
            hand.window = first;
            assert_eq!(hand.shown(), [index]);
            // Its own window still knows it.
            hand.press_key("ctrl-j");
            assert_eq!(hand.shown(), NONE, "{index}");
        }
    }

    #[gpui_kit::test]
    fn a_scroll_and_a_key_with_a_use_end_a_run(cx: &mut TestAppContext) {
        let mut hand = Hand::new(cx);
        for index in [STEADY, KIT] {
            for key in [
                None,
                Some("ctrl-j"),
                Some("ctrl-k"),
                Some("f8"),
                Some("tab"),
            ] {
                hand.begin(index);
                match key {
                    Some(key) => hand.press_key(key),
                    None => hand.send(PlatformInput::Scroll(ScrollEvent {
                        position: point(px(index as f32 * STEP + 30.0), px(TOP + 10.0)),
                        ..Default::default()
                    })),
                }
                assert_eq!(hand.shown(), NONE, "{index} {key:?}");
                hand.assert_waits(index + 1);
            }
            // These are of no use to anybody.
            for key in ["f9", "ctrl-l"] {
                hand.begin(index);
                hand.press_key(key);
                assert_eq!(hand.shown(), [index], "{key}");
                hand.wait(KIT_LINGER * 2);
                assert_eq!(hand.shown(), [index], "{key}");
                hand.hover(index + 1);
                assert_eq!(hand.shown(), [index + 1], "{key}");
            }
        }
    }

    #[gpui_kit::test]
    fn a_tooltip_goes_when_the_pointer_leaves_the_window(cx: &mut TestAppContext) {
        let mut hand = Hand::new(cx);
        for index in [STEADY, KIT] {
            hand.begin(index);
            hand.send(PlatformInput::MouseExited(MouseExitEvent::default()));
            hand.wait(KIT_LINGER);
            assert_eq!(hand.shown(), NONE, "{index}");
        }
    }

    #[gpui_kit::test]
    fn a_run_goes_on_in_another_window_and_ends_after_a_closed_one(cx: &mut TestAppContext) {
        let mut hand = Hand::new(cx);
        let first = hand.window;
        for index in ALL {
            hand.window = first;
            hand.begin(index);
            hand.window = Hand::open(hand.cx);
            hand.hover(index);
            assert_eq!(hand.shown(), [index]);
            // As a popup does, with its tooltip.
            let close = |_, window: &mut Window, _: &mut App| window.remove_window();
            hand.cx.update_window(hand.window, close).unwrap();
            hand.window = first;
            hand.leave();
            hand.wait(KIT_LINGER + RUN_GAP);
            hand.assert_waits(STEADY);
        }
    }

    #[gpui_kit::test]
    fn a_finger_shows_a_tooltip_as_before(cx: &mut TestAppContext) {
        let mut hand = Hand::new(cx);
        let touch = |phase| {
            PlatformInput::Touch(TouchEvent {
                id: TouchId(1),
                phase,
                position: point(px(30.0), px(TOP + 10.0)),
                predicted_position: None,
                force: None,
                timestamp: None,
            })
        };
        hand.send(touch(TouchPhase::Started));
        assert_eq!(hand.shown(), NONE);
        hand.wait(GestureTuning::default().long_press_duration + SOON);
        assert_eq!(hand.shown(), [STEADY]);
        hand.wait(RUN_GAP);
        assert_eq!(hand.shown(), [STEADY]);
        hand.send(touch(TouchPhase::Ended));
        assert_eq!(hand.shown(), NONE);
        // It is no part of a run.
        hand.assert_waits(KIT);
    }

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
