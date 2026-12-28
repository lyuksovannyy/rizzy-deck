//! The routes: sounds that are sent from one application or device to another, next to the mixer.

use super::route_choices::{destination_icon, image_of, is_voice, source_icon};
use super::route_editor::{Done, End, RouteEditor};
use crate::bridge;
use crate::pages::mixer::level::{Fader, Scale};
use crate::pages::mixer::meter::MeterView;
use crate::pages::mixer::strip::mute_icon;
use crate::pages::mixer::widgets::{IconToggle, Name, report, text_button, why};
use crate::services::{
    AudioNews, AudioSettings, RouteHealth, RouteInfo, RouteMeters, ServiceError, Services,
};
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{
    DISABLED, EmptyState, EntryMenu as _, ICON_GAP, ROW_INSET, Removed, Switch, UndoBar, Weight,
    ask_name, does, icon, page_action,
};
use deck_routing::{
    AppRef, AudioRoute, MAX_ROUTE_VOLUME, RouteDestination, RouteSource, RoutingConfig,
};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a volume must rest before it is kept.
const REST: Duration = Duration::from_millis(300);
/// The widths of the meter and the volume, in design pixels.
const METER: f32 = 80.0;
const FADER: f32 = 104.0;
/// How far a fader is from the edges of its place, to have room for its handle at the ends.
const FADER_INSET: f32 = 7.0;
/// How high the first line of a row is: as high as its buttons.
const LINE: f32 = IconToggle::SIZE;
/// More than this does not help to see what belongs together.
const MAX_WIDTH: f32 = 1040.0;

/// Why no route sounds, whatever is wrong with each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pause {
    Mixer,
    Devices,
}

/// The view.
pub struct RoutesView {
    services: Services,
    routes: Vec<RouteInfo>,
    /// The pictures of the applications, by their names.
    images: BTreeMap<AppRef, Option<Arc<Path>>>,
    meters: BTreeMap<String, Entity<MeterView>>,
    /// Somebody looks at it.
    levels: Option<Task<()>>,
    down: Option<ServiceError>,
    pause: Option<Pause>,
    /// The strip in the Mixer silences all of them.
    muted: bool,
    editor: Option<Entity<RouteEditor>>,
    /// A volume that is being changed.
    held: Option<(String, u16, Task<()>)>,
    removed: Option<Removed<(usize, AudioRoute)>>,
    narrow: bool,
    scroll: ScrollHandle,
    /// The rows, by the ids of the routes, and the button that adds one: where the keyboard goes when
    /// the editor is closed.
    rows: BTreeMap<String, FocusHandle>,
    add_focus: FocusHandle,
    _tasks: [Task<()>; 5],
}

impl RoutesView {
    /// The routes there are now.
    pub fn new(cx: &mut Context<Self>) -> Self {
        let services = Services::global(cx).clone();
        let tasks = [
            bridge::deliver(services.routes.subscribe(), cx, |this, _, cx| {
                this.refresh(cx);
            }),
            bridge::deliver(services.settings.subscribe(), cx, |this, _, cx| {
                this.refresh(cx);
            }),
            bridge::deliver(services.changes(), cx, |this, _, cx| this.refresh(cx)),
            bridge::deliver(services.audio.subscribe(), cx, |this, news, cx| {
                if news
                    .iter()
                    .any(|news| matches!(news, AudioNews::MixerChanged))
                {
                    this.refresh(cx);
                }
            }),
            bridge::deliver(services.routing.subscribe_graph(), cx, |this, _, cx| {
                // Applications come and go while the user looks for one.
                if let Some(editor) = &this.editor {
                    editor.update(cx, RouteEditor::look);
                }
            }),
        ];
        let mut this = Self {
            services,
            routes: Vec::new(),
            images: BTreeMap::new(),
            meters: BTreeMap::new(),
            levels: None,
            down: None,
            pause: None,
            muted: false,
            editor: None,
            held: None,
            removed: None,
            narrow: false,
            scroll: ScrollHandle::new(),
            rows: BTreeMap::new(),
            add_focus: cx.focus_handle(),
            _tasks: tasks,
        };
        this.refresh(cx);
        this
    }

    /// The routes, as they are shown.
    pub fn routes(&self) -> &[RouteInfo] {
        &self.routes
    }

    /// The route that is being made or changed.
    pub fn editor(&self) -> Option<&Entity<RouteEditor>> {
        self.editor.as_ref()
    }

    /// The meter of a route.
    pub fn meter(&self, id: &str) -> Option<&Entity<MeterView>> {
        self.meters.get(id)
    }

    /// Measures the routes from now on, or stops.
    pub fn set_live(&mut self, live: bool, cx: &mut Context<Self>) {
        if !live {
            self.levels = None;
        } else if self.levels.is_none() {
            let levels = self.services.routes.subscribe_meters();
            self.levels = Some(bridge::deliver(levels, cx, |this, batch, cx| {
                if let Some(levels) = batch.last() {
                    this.follow(levels, Instant::now(), cx);
                }
            }));
        }
    }

    /// Hands the levels to the meters.
    pub fn follow(&self, levels: &RouteMeters, now: Instant, cx: &mut Context<Self>) {
        for (id, meter) in &self.meters {
            let level = levels.get(id).copied().unwrap_or_default();
            meter.update(cx, |meter, cx| meter.follow(level, now, cx));
        }
    }

    /// Lays the rows out for the width there is.
    pub fn set_narrow(&mut self, narrow: bool, cx: &mut Context<Self>) {
        if self.narrow != narrow {
            self.narrow = narrow;
            if let Some(editor) = &self.editor {
                editor.update(cx, |editor, cx| editor.set_narrow(narrow, cx));
            }
            cx.notify();
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let routes = self.services.routes.list();
        let down = self.services.routes.status().err();
        let settings = &self.services.settings;
        let pause = if !settings.get::<AudioSettings>().enabled {
            Some(Pause::Mixer)
        } else if !settings.get::<RoutingConfig>().enabled {
            Some(Pause::Devices)
        } else {
            None
        };
        let muted = self.services.audio.are_routes_muted();
        if self.routes == routes && self.down == down && self.pause == pause && self.muted == muted
        {
            return;
        }
        (self.routes, self.down, self.pause, self.muted) = (routes, down, pause, muted);
        let routes = &self.routes;
        (self.meters).retain(|id, _| routes.iter().any(|info| info.route.id == *id));
        (self.rows).retain(|id, _| routes.iter().any(|info| info.route.id == *id));
        for info in routes {
            if !self.rows.contains_key(&info.route.id) {
                (self.rows).insert(info.route.id.clone(), cx.focus_handle());
            }
            if !self.meters.contains_key(&info.route.id) {
                let meter = cx.new(|_| MeterView::new(Axis::Horizontal));
                self.meters.insert(info.route.id.clone(), meter);
            }
        }
        for info in &self.routes {
            let is_quiet = info.health != RouteHealth::Active || info.route.muted || muted;
            let meter = &self.meters[&info.route.id];
            meter.update(cx, |meter, cx| {
                meter.set_dimmed(is_quiet, cx);
                if info.health != RouteHealth::Active {
                    meter.rest(cx);
                }
            });
        }
        self.look_for_images(cx);
        cx.notify();
    }

    /// Finds the pictures of applications that are new here, in the background.
    fn look_for_images(&mut self, cx: &mut Context<Self>) {
        let apps = self.routes.iter().flat_map(|info| {
            let source = match &info.route.source {
                RouteSource::App { app, .. } => Some(app),
                _ => None,
            };
            let destination = match &info.route.destination {
                RouteDestination::App { app, .. } => Some(app),
                _ => None,
            };
            source.into_iter().chain(destination)
        });
        let new: Vec<AppRef> = apps
            .filter(|app| !self.images.contains_key(app))
            .cloned()
            .collect();
        if new.is_empty() {
            return;
        }
        (self.images).extend(new.iter().map(|app| (app.clone(), None)));
        let services = self.services.clone();
        let job = cx.background_executor().spawn(async move {
            let found = new.into_iter().map(|app| {
                let image = image_of(&services, &app);
                (app, image)
            });
            found.collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let found = job.await;
            // Fails only while the window is being closed.
            let _ = this.update(cx, |this, cx| {
                this.images.extend(found);
                cx.notify();
            });
        })
        .detach();
    }

    /// Leads to the editor for a new route, or to the one that is open.
    pub fn go_to_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.editor {
            Some(editor) => {
                self.scroll.scroll_to_item(0);
                editor.update(cx, |editor, cx| editor.come_back(window, cx));
            }
            None => self.add(window, cx),
        }
    }

    /// Opens the editor for a new route, unless there is one already or there can be no routes.
    pub fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_add() {
            return;
        }
        self.open_editor(None, window, cx);
        if let Some(editor) = self.editor.clone() {
            cx.defer_in(window, move |_, window, cx| {
                editor.update(cx, |editor, cx| {
                    editor.open_picker(End::Source, true, window, cx);
                });
            });
        }
    }

    fn can_add(&self) -> bool {
        self.down.is_none() && self.editor.is_none()
    }

    /// Gives the keyboard to a route, by its id, if it is there.
    pub fn go_to(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(focus) = self.rows.get(id).cloned() else {
            return;
        };
        self.reveal(id);
        cx.defer_in(window, move |_, window, cx| focus.focus(window, cx));
        cx.notify();
    }

    /// Scrolls to a route.
    fn reveal(&self, id: &str) {
        let index = self.routes.iter().position(|info| info.route.id == id);
        if let Some(index) = index {
            // Those that stand above the routes in the same list.
            let has_note = self.pause.is_some() || self.shows_mute();
            let above = usize::from(self.editor.is_some()) + usize::from(has_note);
            self.scroll.scroll_to_item(above + index);
        }
    }

    fn open_editor(&mut self, of: Option<AudioRoute>, window: &mut Window, cx: &mut Context<Self>) {
        let narrow = self.narrow;
        let changed = of.as_ref().map(|route| route.id.clone());
        let editor = cx.new(|cx| RouteEditor::new(of, narrow, cx));
        cx.subscribe_in(&editor, window, move |this, _, Done(made), window, cx| {
            this.editor = None;
            this.refresh(cx);
            // To what it was about, or Tab would start again at the top of the window.
            let row = made.as_ref().or(changed.as_ref());
            let at = row.and_then(|id| this.rows.get(id));
            let focus = at.unwrap_or(&this.add_focus).clone();
            if let Some(made) = made {
                this.reveal(made);
            }
            cx.defer_in(window, move |_, window, cx| focus.focus(window, cx));
            cx.notify();
        })
        .detach();
        let focus = editor.read(cx).focus_handle().clone();
        cx.defer_in(window, move |_, window, cx| focus.focus(window, cx));
        self.editor = Some(editor);
        self.scroll.scroll_to_item(0);
        cx.notify();
    }

    /// Follows the slider at once, and keeps the volume when it rests.
    fn set_volume(&mut self, id: &str, volume: u16, cx: &mut Context<Self>) {
        self.keep_volume(Some(id), cx);
        self.services.routes.try_volume(id, volume);
        let rest = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REST).await;
            // Fails only while the window is being closed.
            let _ = this.update(cx, |this, cx| this.keep_volume(None, cx));
        });
        self.held = Some((id.to_owned(), volume, rest));
        cx.notify();
    }

    /// Keeps the volume that was tried last, unless it is that of the route `held`.
    fn keep_volume(&mut self, held: Option<&str>, cx: &mut Context<Self>) {
        if self
            .held
            .as_ref()
            .is_some_and(|(id, ..)| Some(id.as_str()) == held)
        {
            return;
        }
        if let Some((id, volume, _)) = self.held.take() {
            let result = self.services.routes.set_volume(&id, volume);
            report("The volume was not changed", result, &self.services);
            self.refresh(cx);
        }
    }

    fn change<T, E: std::fmt::Display>(
        &mut self,
        result: Result<T, E>,
        cx: &mut Context<Self>,
    ) -> Option<T> {
        let result = report("The route was not changed", result, &self.services);
        self.refresh(cx);
        result
    }

    fn remove(&mut self, id: &str, cx: &mut Context<Self>) {
        let result = self.services.routes.remove(id);
        if let Some(gone) = self.change(result, cx) {
            self.removed = Some(Removed::new(gone, cx, |this, cx| {
                this.removed = None;
                cx.notify();
            }));
            cx.notify();
        }
    }

    fn undo(&mut self, cx: &mut Context<Self>) {
        if let Some(removed) = self.removed.take() {
            let (at, route) = removed.what;
            let result = self.services.routes.restore(at, route);
            self.change(result, cx);
            cx.notify();
        }
    }

    fn render_undo(&self, cx: &Context<Self>) -> Option<UndoBar> {
        let (_, route) = &self.removed.as_ref()?.what;
        let title = route.title(&self.services.settings.get());
        let undo = cx.listener(|this, _, _, cx| this.undo(cx));
        let bar = UndoBar::new(&title, "the route", undo);
        Some(bar.on_close(cx.listener(|this, _, _, cx| {
            this.removed = None;
            cx.notify();
        })))
    }

    /// Says that every route is off, and offers to change that.
    fn render_pause(&self, pause: Pause, cx: &Context<Self>) -> impl IntoElement {
        let (text, label) = match pause {
            Pause::Mixer => (
                "The mixer is off, and the routes with it.",
                "Turn on the mixer",
            ),
            Pause::Devices => (
                "Virtual audio devices are off, which the routes are made of.",
                "Turn them on",
            ),
        };
        let button =
            text_button("resume", None, label, cx).on_click(cx.listener(move |this, _, _, cx| {
                let settings = &this.services.settings;
                let result = match pause {
                    Pause::Mixer => settings.update::<AudioSettings>(|s| s.enabled = true),
                    Pause::Devices => {
                        settings.update::<RoutingConfig>(|config| config.enabled = true)
                    }
                };
                report("It was not switched on", result, &this.services);
                this.refresh(cx);
            }));
        note("power", text, button, cx)
    }

    /// Whether to say that the Mixer mutes the routes. While all of them are off, that does not matter.
    fn shows_mute(&self) -> bool {
        self.muted && self.pause.is_none() && !self.routes.is_empty()
    }

    /// Says that the strip in the Mixer mutes all routes, which may be hidden there.
    fn render_mute(&self, cx: &Context<Self>) -> impl IntoElement {
        let unmute = cx.listener(|this, _, _, cx| {
            let result = this.services.audio.unmute_routes();
            report("The routes are still muted", result, &this.services);
            this.refresh(cx);
        });
        let button = text_button("unmute-routes", None, "Unmute", cx).on_click(unmute);
        note("volume-x", "All routes are muted in the Mixer.", button, cx)
    }

    /// The picture of an end: that of the application, or an icon.
    fn picture(
        &self,
        app: Option<&AppRef>,
        name: &'static str,
        is_on: bool,
        cx: &App,
    ) -> AnyElement {
        match app.and_then(|app| self.images.get(app)?.clone()) {
            Some(path) => img(path)
                .size(u(16.0))
                .flex_none()
                .when(!is_on, |image| image.opacity(DISABLED))
                .into_any_element(),
            None => icon(name, 16.0, cx.tokens().text_secondary).into_any_element(),
        }
    }

    fn menu_button(&self, info: &RouteInfo, cx: &Context<Self>) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        let (route, title) = (info.route.clone(), info.title.clone());
        Button::new("route-menu")
            .ghost()
            .xsmall()
            .icon(icon("ellipsis", 14.0, cx.tokens().text_secondary))
            .tooltip("More")
            .accessibility_label(format!("More for {title}"))
            .dropdown_menu(move |menu, _, _| match this.upgrade() {
                Some(this) => Self::menu(&this, menu, &route, &title),
                None => menu,
            })
    }

    fn set_enabled(&mut self, id: &str, on: bool, cx: &mut Context<Self>) {
        let result = self.services.routes.set_enabled(id, Some(on));
        self.change(result, cx);
    }

    fn toggle_mute(&mut self, id: &str, cx: &mut Context<Self>) {
        let result = self.services.routes.set_muted(id, None);
        self.change(result, cx);
    }

    /// Whether the application is also heard where it plays without the route.
    fn set_audible(&mut self, id: &str, on: bool, cx: &mut Context<Self>) {
        let result = self.services.routes.set_audible(id, on);
        self.change(result, cx);
    }

    /// What can be done with a route.
    fn menu(this: &Entity<Self>, menu: PopupMenu, route: &AudioRoute, title: &str) -> PopupMenu {
        let id = || route.id.clone();
        let of_call = match &route.destination {
            RouteDestination::App {
                app,
                keep_microphone,
            } => Some((app.label().to_owned(), *keep_microphone)),
            _ => None,
        };
        let of_call = |menu: PopupMenu| match of_call {
            None => menu,
            Some((app, keeps)) => {
                let id = id();
                let item = PopupMenuItem::new(format!("{app} hears your microphone, too"));
                menu.item(does(this, item.checked(keeps), move |this, _, cx| {
                    let result = this.services.routes.set_keep_microphone(&id, !keeps);
                    this.change(result, cx);
                }))
            }
        };
        let (switched, is_on) = (id(), route.enabled);
        let switch = PopupMenuItem::new(if is_on { "Turn off" } else { "Turn on" });
        let (muted, mute) = (id(), PopupMenuItem::new("Mute").checked(route.muted));
        let menu = menu
            .item(does(this, switch, move |this, _, cx| {
                this.set_enabled(&switched, !is_on, cx);
            }))
            .item(does(this, mute, move |this, _, cx| {
                this.toggle_mute(&muted, cx);
            }));
        let menu = match &route.source {
            RouteSource::App { app, .. } => {
                let (id, is_audible) = (id(), route.keep_audible);
                let title = format!("Hear {} where it usually plays", app.label());
                let item = PopupMenuItem::new(title).checked(is_audible);
                menu.item(does(this, item, move |this, _, cx| {
                    this.set_audible(&id, !is_audible, cx);
                }))
            }
            _ => menu,
        };
        let menu = menu.separator();
        let (is_mono, mono, removed) = (route.mono, id(), id());
        let (rename, named, edited) = (this.downgrade(), route.clone(), route.clone());
        let current = match route.name.is_empty() {
            true => title.to_owned(),
            false => route.name.clone(),
        };
        of_call(menu)
            .item(does(
                this,
                PopupMenuItem::new("Mono: the same on both sides").checked(is_mono),
                move |this, _, cx| {
                    let result = this.services.routes.set_mono(&mono, !is_mono);
                    this.change(result, cx);
                },
            ))
            .separator()
            .item(
                PopupMenuItem::new("Rename\u{2026}").on_click(move |_, window, cx| {
                    let (this, id) = (rename.clone(), named.id.clone());
                    ask_name(
                        "Rename the route",
                        "Shortcuts, the palette and radial menus call it that, too.",
                        "Rename",
                        current.clone(),
                        window,
                        cx,
                        move |name, _, cx| {
                            // Fails only while the window is being closed.
                            let _ = this.update(cx, |this, cx| {
                                let result = this.services.routes.rename(&id, &name);
                                this.change(result, cx);
                            });
                        },
                    );
                }),
            )
            .item(does(
                this,
                PopupMenuItem::new("Change source or destination\u{2026}"),
                move |this, window, cx| this.open_editor(Some(edited.clone()), window, cx),
            ))
            .separator()
            .item(does(
                this,
                PopupMenuItem::new("Remove"),
                move |this, _, cx| this.remove(&removed, cx),
            ))
    }

    /// The buttons at the right end of a route.
    fn render_buttons(&self, info: &RouteInfo, cx: &Context<Self>) -> impl IntoElement {
        let route = &info.route;
        let title = &info.title;
        let id = || route.id.clone();
        // What is off does not ask to be looked at.
        let quiet = |button: IconToggle| match route.enabled {
            true => button,
            false => button.plain(),
        };
        let mute = {
            let id = id();
            let label = match route.muted {
                true => format!("Unmute {title}"),
                false => format!("Mute {title}"),
            };
            quiet(IconToggle::new("mute", mute_icon(route.muted), label))
                .on(route.muted)
                .on_color(cx.tokens().danger)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.toggle_mute(&id, cx);
                }))
        };
        let audible = match &route.source {
            RouteSource::App { app, .. } => {
                let (id, keep) = (id(), !route.keep_audible);
                let app = app.label();
                let (icon, label) = match route.keep_audible {
                    true => ("ear", format!("You hear {app} where it usually plays")),
                    false => (
                        "ear-off",
                        format!("You do not hear {app} where it usually plays"),
                    ),
                };
                let button = quiet(IconToggle::new("audible", icon, label))
                    .on(route.keep_audible)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_audible(&id, keep, cx);
                    }));
                Some(button)
            }
            _ => None,
        };
        let switch = {
            let id = id();
            Switch::new("enabled")
                .small()
                .checked(route.enabled)
                .accessibility_label(format!("Route {title}"))
                .on_click(cx.listener(move |this, on: &bool, _, cx| {
                    this.set_enabled(&id, *on, cx);
                }))
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(u(4.0))
            .child(match audible {
                Some(audible) => audible.into_any_element(),
                // The others stand below each other all the same.
                None => div().size(u(IconToggle::SIZE)).into_any_element(),
            })
            .child(mute)
            .child(self.menu_button(info, cx))
            .child(div().pl(u(4.0)).child(switch))
    }

    /// The volume of a route with its number.
    fn render_volume(&self, info: &RouteInfo, cx: &Context<Self>) -> impl IntoElement {
        let route = &info.route;
        let held = self.held.as_ref().filter(|(id, ..)| *id == route.id);
        let volume = held.map_or(route.volume, |(_, volume, _)| *volume);
        let shown = format!("{volume} %");
        let (view, id) = (cx.weak_entity(), route.id.clone());
        let fader = Fader::new(
            "volume",
            format!("Volume of {}", info.title),
            f32::from(volume),
            shown.clone(),
            Scale::linear(0.0, f32::from(MAX_ROUTE_VOLUME), 100.0),
            Axis::Horizontal,
        )
        .fill()
        .whole()
        .dimmed(route.muted || !route.enabled)
        .on_change(move |value, _, cx| {
            // Fails only while the window is being closed.
            let _ = view.update(cx, |this, cx| {
                this.set_volume(&id, value.round().max(0.0) as u16, cx);
            });
        });
        div()
            .h(u(LINE))
            .flex()
            .items_center()
            .gap(u(4.0))
            .child(match self.narrow {
                // The track begins where the meter and the text above it do.
                true => div().flex_1().min_w_0().ml(u(-FADER_INSET)).child(fader),
                false => div().w(u(FADER)).child(fader),
            })
            .child(
                div()
                    .w(u(40.0))
                    .flex_none()
                    .text_right()
                    .text_size(u(text::SMALL))
                    .text_color(cx.tokens().text_secondary)
                    .child(shown),
            )
    }

    /// How a route is doing, in a line, or in as many as a problem needs.
    fn render_state(&self, info: &RouteInfo, cx: &Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens();
        let is_failed = matches!(info.health, RouteHealth::Failed { .. });
        let warns = info.health == RouteHealth::Active && info.warning.is_some();
        let state = state_text(info, self.muted);
        let dot = |color: Hsla, is_filled: bool| {
            div()
                .h(u(16.0))
                .w(u(16.0))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .size(u(6.0))
                        .rounded_full()
                        .border_1()
                        .border_color(color)
                        .when(is_filled, |dot| dot.bg(color)),
                )
        };
        let alert = |color: Hsla| {
            let mark = icon("triangle-alert", 14.0, color);
            div()
                .h(u(16.0))
                .w(u(16.0))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(mark)
        };
        // Not only by the color, which can be that of the accent.
        let mark = match &info.health {
            RouteHealth::Failed { .. } => alert(tokens.danger),
            RouteHealth::Active if warns => alert(tokens.warning),
            RouteHealth::Active if info.route.muted || self.muted => {
                dot(tokens.text_tertiary, true)
            }
            RouteHealth::Active => dot(tokens.accent, true),
            RouteHealth::Waiting(_) => dot(tokens.warning, false),
            RouteHealth::Off => dot(tokens.text_tertiary, false),
        };
        let warning = info.warning.clone().filter(|_| warns);
        let change = is_failed.then(|| {
            let route = info.route.clone();
            text_button("route-change", None, "Change\u{2026}", cx).on_click(cx.listener(
                move |this, _, window, cx| this.open_editor(Some(route.clone()), window, cx),
            ))
        });
        div()
            .id("route-state")
            .role(Role::Status)
            .aria_label(state.clone())
            .test_support()
            .min_w_0()
            .flex()
            // Below the names, as the pictures of those are as wide as the mark.
            .gap(u(8.0))
            .text_size(u(text::SMALL))
            .line_height(u(16.0))
            .text_color(match is_failed {
                true => tokens.text,
                false => tokens.text_secondary,
            })
            .child(mark)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(state)
                    .children(warning.map(|warning| div().child(warning))),
            )
            .children(change)
    }

    /// Where the sound comes from and who hears it, in two columns that are the same in every row.
    fn render_ends(&self, info: &RouteInfo, cx: &Context<Self>) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let route = &info.route;
        // A name of its own stands above them, and is what the route is called then.
        let is_named = !route.name.is_empty();
        let color = match (route.enabled, is_named) {
            (true, false) => tokens.text,
            (true, true) => tokens.text_secondary,
            (false, _) => tokens.text_tertiary,
        };
        let (size, height) = match is_named {
            true => (text::SMALL, 20.0),
            false => (text::BODY, LINE),
        };
        let source_app = match &route.source {
            RouteSource::App { app, .. } => Some(app),
            _ => None,
        };
        let destination_app = match &route.destination {
            RouteDestination::App { app, .. } => Some(app),
            _ => None,
        };
        let end = |id: &'static str, picture: AnyElement, name: &str| {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(u(8.0))
                .child(picture)
                .child(Name::new(id, name.to_owned()))
        };
        div()
            .h(u(height))
            .flex()
            .items_center()
            .gap(u(8.0))
            .text_size(u(size))
            .line_height(u(height.min(20.0)))
            .text_color(color)
            .child(end(
                "source",
                self.picture(source_app, source_icon(&route.source), route.enabled, cx),
                &info.source,
            ))
            .child(icon("arrow-right", 14.0, tokens.text_tertiary))
            .child(end(
                "destination",
                self.picture(
                    destination_app,
                    destination_icon(&route.destination),
                    route.enabled,
                    cx,
                ),
                &info.destination,
            ))
    }

    fn render_route(&self, index: usize, info: &RouteInfo, cx: &Context<Self>) -> AnyElement {
        let tokens = cx.tokens();
        let route = &info.route;
        let name = (!route.name.is_empty()).then(|| {
            div()
                .h(u(LINE))
                .flex()
                .items_center()
                .text_size(u(text::BODY))
                .line_height(u(20.0))
                .text_color(match route.enabled {
                    true => tokens.text,
                    false => tokens.text_tertiary,
                })
                .child(Name::new("name", route.name.clone()))
        });
        // One that measures nothing would look like silence.
        let is_active = info.health == RouteHealth::Active;
        let meter = self.meters.get(&route.id).filter(|_| is_active).cloned();
        let ends = self.render_ends(info, cx);
        let state = self.render_state(info, cx);
        let volume = self.render_volume(info, cx);
        let buttons = self.render_buttons(info, cx);
        let row = div()
            .id(("route", index))
            .role(Role::ListItem)
            .aria_label(info.title.clone())
            .test_support()
            .when_some(self.rows.get(&route.id), |row, focus| {
                row.track_focus(focus)
            })
            .px(u(ROW_INSET - 1.0))
            .py(u(5.0))
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(tokens.accent.opacity(0.0))
            .focus_visible(|style| style.border_color(tokens.accent))
            .hover(|style| style.bg(tokens.hovered));
        let row = match self.narrow {
            false => row
                .flex()
                .items_start()
                .gap(u(12.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .children(name)
                        .child(ends)
                        .child(state),
                )
                .child(
                    div()
                        .h(u(LINE))
                        .w(u(METER))
                        .flex_none()
                        .flex()
                        .flex_col()
                        .justify_center()
                        .children(meter),
                )
                .child(volume)
                .child(buttons),
            true => row
                .children(name)
                .child(ends)
                .child(state)
                .children(meter.map(|meter| div().pt(u(6.0)).child(meter)))
                .child(
                    div()
                        .pt(u(2.0))
                        .flex()
                        .items_center()
                        .gap(u(8.0))
                        .child(div().flex_1().min_w_0().child(volume))
                        .child(buttons),
                ),
        };
        let (route, title, focus) = (
            route.clone(),
            info.title.clone(),
            self.rows.get(&route.id).cloned(),
        );
        row.entry_menu_of(
            cx.weak_entity(),
            None,
            move |_, window, cx| {
                if let Some(focus) = &focus {
                    focus.focus(window, cx);
                }
            },
            move |this, menu, _, _| Self::menu(this, menu, &route, &title),
        )
        .into_any_element()
    }

    fn add_button(id: &'static str, weight: Weight, compact: bool, cx: &Context<Self>) -> Button {
        page_action(id, "Add route", Some("plus"), weight, compact, cx)
            .on_click(cx.listener(|this, _, window, cx| this.add(window, cx)))
    }

    /// The button for the head of the page.
    pub fn header_button(this: &Entity<Self>, compact: bool, cx: &mut App) -> Option<Button> {
        this.update(cx, |this, cx| {
            let is_open = this.can_add();
            let weight = Weight::beside_empty(this.routes.is_empty());
            let focus = this.add_focus.clone();
            is_open.then(|| Self::add_button("add-route", weight, compact, cx).track_focus(&focus))
        })
    }
}

/// Something about all routes, with a button that changes it, above them.
fn note(name: &str, text: &'static str, button: Button, cx: &App) -> impl IntoElement + use<> {
    div()
        .mx(u(8.0))
        .my(u(4.0))
        .px(u(ROW_INSET))
        .py(u(8.0))
        .flex()
        .items_center()
        .gap(u(ICON_GAP))
        .rounded(px(radius::CONTROL))
        .bg(cx.tokens().raised)
        .child(icon(name, 16.0, cx.tokens().text_secondary))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(u(text::BODY))
                .line_height(u(20.0))
                .text_color(cx.tokens().text_secondary)
                .child(text),
        )
        .child(button)
}

/// How a route is doing, in words. `muted` tells that the Mixer mutes all of them. Says what became of the sound where it usually plays, and of the
/// microphone that it takes the place of.
fn state_text(info: &RouteInfo, muted: bool) -> String {
    let route = &info.route;
    let unheard = match &route.source {
        RouteSource::App { app, .. } if !route.keep_audible => Some(app.label()),
        _ => None,
    };
    let state = match &info.health {
        RouteHealth::Off if route.enabled => return "Paused".to_owned(),
        RouteHealth::Off => return "Off".to_owned(),
        RouteHealth::Waiting(what) => return format!("Waiting for {what}"),
        RouteHealth::Failed { problem, fix } => {
            let fix = fix.as_deref().unwrap_or_default();
            return format!("{problem} {fix}").trim().to_owned();
        }
        RouteHealth::Active if route.muted => "Muted".to_owned(),
        RouteHealth::Active if muted => "Muted in the Mixer".to_owned(),
        RouteHealth::Active => match (&info.microphone, &route.destination) {
            (Some(name), _) => {
                format!(
                    "Active. Choose \u{201c}{name}\u{201d} as the microphone in any application"
                )
            }
            (None, RouteDestination::Output { .. }) if unheard.is_some() => {
                return format!("Active, heard only on {}", info.destination);
            }
            (None, RouteDestination::App { .. }) if is_voice(&route.source) => "Active".to_owned(),
            (
                None,
                RouteDestination::App {
                    keep_microphone, ..
                },
            ) => match keep_microphone {
                true => "Active, together with its microphone".to_owned(),
                false => "Active, in place of its microphone".to_owned(),
            },
            _ => "Active".to_owned(),
        },
    };
    match unheard {
        Some(app) => format!("{state}. You do not hear {app}"),
        None => state,
    }
}

impl Render for RoutesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(error) = &self.down {
            let (title, text) = match error {
                ServiceError::Starting(_) => (
                    "Starting the audio devices\u{2026}".into(),
                    "The routes are made as soon as they are there.".into(),
                ),
                ServiceError::Off(_) => (
                    "There are no routes".into(),
                    "Virtual audio devices are not part of this run.".into(),
                ),
                other => why(other),
            };
            return EmptyState::new("route", title, text).into_any_element();
        }
        if self.routes.is_empty() && self.editor.is_none() && self.removed.is_none() {
            let text = "A route sends the sound of one application or device to another. Let a \
                        voice call hear a game as its microphone, or play a browser tab on a \
                        second output.";
            return EmptyState::new("route", "No routes", text)
                .action(Self::add_button("add-first-route", Weight::Main, false, cx))
                .into_any_element();
        }
        let wide = || div().w_full().max_w(u(MAX_WIDTH));
        let rows = self.routes.iter().enumerate();
        let rows: Vec<AnyElement> = rows
            .map(|(index, info)| self.render_route(index, info, cx))
            .collect();
        div()
            .size_full()
            .relative()
            .child(
                div()
                    .id("routes-list")
                    .role(Role::List)
                    .aria_label("Routes")
                    .test_support()
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .px(u(8.0))
                    .pt(u(4.0))
                    .pb(u(16.0))
                    .children(self.editor.clone().map(|editor| wide().child(editor)))
                    .children(
                        self.pause
                            .map(|pause| wide().child(self.render_pause(pause, cx))),
                    )
                    .children((self.shows_mute()).then(|| wide().child(self.render_mute(cx))))
                    .children(rows.into_iter().map(|row| wide().child(row))),
            )
            .vertical_scrollbar(&self.scroll)
            .children(self.render_undo(cx))
            .into_any_element()
    }
}
