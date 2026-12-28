//! The strip of the App Router: one level, one mute and one meter for everything that the routes carry.
//! That sound is in no mix, so it has neither a second fader nor a solo, and calls are not about it.

use super::level::{Fader, Scale, decibels, parse_level};
use super::meter::{self, MeterView};
use super::open_router;
use super::strip::{active_effects, mute_icon};
use super::strip_parts::{
    FLAT_LEVEL, HEAD, OfChannel, Place, StripEvent, axis_of, color_of, frame, header, look_items,
    move_items, tall_header, title,
};
use super::widgets::{IconToggle, Typing, text_button, value_button, why};
use crate::bridge;
use crate::builtin_keys;
use crate::pages::app_router::View;
use crate::services::{
    ChainTarget, EFFECTS_DELAY_MS, RouteHealth, RouteInfo, ServiceError, Services,
};
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::SteadyTooltip as _;
use crate::ui::{EntryMenu as _, FieldMenu as _, ask_name, does, icon, keyed_item};
use deck_audio::{ChannelConfig, ChannelId, MixId};
use deck_routing::RoutingConfig;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::time::Instant;

/// The icon that it has at first, and that no other channel can choose.
const ICON: &str = "route";
/// The width of the button in place of the meter, in design pixels.
const ADD: f32 = 52.0;

/// How bad it is what the line says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tone {
    /// Nothing is wrong.
    Quiet,
    /// Something is not as it was set.
    Warning,
    /// Something does not work.
    Problem,
}

/// How the routes are doing, all together.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
enum Routes {
    /// There are none.
    #[default]
    None,
    /// The virtual devices are off.
    Off,
    /// Nobody makes them yet.
    Starting,
    /// Nobody makes them, and why.
    Down(String),
    /// So many, of which so many are switched on. What is wrong with which of them.
    Some {
        count: usize,
        on: usize,
        failed: Vec<String>,
        /// Those that are heard, but not with the effects that there are.
        without_effects: Vec<String>,
    },
}

impl Routes {
    fn read(services: &Services) -> Self {
        let routes = services.routes.list();
        let is_enabled = services.settings.get::<RoutingConfig>().enabled;
        Self::of(&routes, is_enabled, services.routes.status().err())
    }

    fn of(routes: &[RouteInfo], is_enabled: bool, down: Option<ServiceError>) -> Self {
        if routes.is_empty() {
            return Self::None;
        }
        if !is_enabled {
            return Self::Off;
        }
        match down {
            None => {}
            Some(ServiceError::Starting(_)) => return Self::Starting,
            Some(error) => {
                let (problem, fix) = why(&error);
                return Self::Down(format!("{problem} {fix}").trim().to_owned());
            }
        }
        let failed = routes.iter().filter_map(|info| match &info.health {
            RouteHealth::Failed { problem, .. } => Some(format!("{}: {problem}", info.title)),
            _ => None,
        });
        let without_effects = routes.iter().filter_map(|info| {
            let problem = info.effects_problem.as_ref()?;
            (info.health == RouteHealth::Active).then(|| format!("{}: {problem}", info.title))
        });
        Self::Some {
            count: routes.len(),
            on: routes.iter().filter(|info| info.route.enabled).count(),
            failed: failed.collect(),
            without_effects: without_effects.collect(),
        }
    }

    /// Whether something may sound now.
    fn is_on(&self) -> bool {
        matches!(self, Self::Some { on, .. } if *on > 0)
    }

    /// In a few words, and in more of them; and how bad it is.
    fn line(&self) -> (String, String, Tone) {
        let open = || "Open the App Router".to_owned();
        match self {
            Self::None => ("No routes".into(), open(), Tone::Quiet),
            Self::Off => {
                let why = "Virtual audio devices are off, which the routes are made of.";
                ("Off".into(), why.into(), Tone::Quiet)
            }
            Self::Starting => ("Starting\u{2026}".into(), open(), Tone::Quiet),
            Self::Down(why) => ("Not available".into(), why.clone(), Tone::Problem),
            Self::Some { failed, .. } if !failed.is_empty() => {
                let line = match failed.len() {
                    1 => "1 does not work".into(),
                    count => format!("{count} do not work"),
                };
                (line, failed.join("\n"), Tone::Problem)
            }
            Self::Some {
                without_effects, ..
            } if !without_effects.is_empty() => {
                let line = format!("{} without effects", without_effects.len());
                (line, without_effects.join("\n"), Tone::Warning)
            }
            Self::Some { count, on, .. } if on < count => {
                (format!("{on} of {count} on"), open(), Tone::Quiet)
            }
            Self::Some { count: 1, .. } => ("1 route".into(), open(), Tone::Quiet),
            Self::Some { count, .. } => (format!("{count} routes"), open(), Tone::Quiet),
        }
    }
}

/// The strip.
pub struct RouterStrip {
    services: Services,
    config: ChannelConfig,
    place: Place,
    routes: Routes,
    /// How many effects are active on every route.
    effects: usize,
    meter: Entity<MeterView>,
    focus: FocusHandle,
    narrow: bool,
    /// The level that is being typed.
    typing: Option<Typing>,
    /// Whether somebody looks at the page.
    is_live: bool,
    /// Whether the strip is not scrolled away.
    is_in_sight: bool,
    /// Reads the level, which costs something on Linux, see
    /// [`subscribe_strip_meter`](crate::services::Routes::subscribe_strip_meter).
    levels: Option<Task<()>>,
    _news: Task<()>,
    /// How often it was drawn, for tests and measurements.
    pub renders: usize,
}

impl EventEmitter<StripEvent> for RouterStrip {}

impl Focusable for RouterStrip {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl OfChannel for RouterStrip {
    fn services(&self) -> &Services {
        &self.services
    }

    fn config(&self) -> &ChannelConfig {
        &self.config
    }

    fn place(&self) -> Place {
        self.place
    }

    fn is_narrow(&self) -> bool {
        self.narrow
    }

    fn show(&mut self, config: ChannelConfig, cx: &mut Context<Self>) {
        self.config = config;
        self.dim_meter(cx);
    }

    fn rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        ask_name(
            "Rename channel",
            "The name is shown here. The page App Router keeps its own.",
            "Rename",
            self.config.name.clone(),
            window,
            cx,
            move |name, _, cx| {
                // Fails only when the channel is gone.
                let _ = this.update(cx, |this, cx| {
                    this.act(cx, |mixer, id| mixer.set_name(id, name.as_str()));
                });
            },
        );
    }
}

impl RouterStrip {
    /// The strip of the channel that is outside of the mixes.
    pub fn new(config: ChannelConfig, place: Place, narrow: bool, cx: &mut Context<Self>) -> Self {
        let services = Services::global(cx).clone();
        let news = bridge::deliver(services.routes.subscribe(), cx, |this: &mut Self, _, cx| {
            this.look(cx);
        });
        let this = Self {
            routes: Routes::read(&services),
            effects: active_effects(&services, ChainTarget::Channel(config.id)),
            services,
            config,
            place,
            meter: cx.new(|_| MeterView::new(axis_of(narrow))),
            focus: cx.focus_handle().tab_stop(true),
            narrow,
            typing: None,
            is_live: false,
            is_in_sight: true,
            levels: None,
            _news: news,
            renders: 0,
        };
        this.dim_meter(cx);
        this
    }

    /// The channel.
    pub fn id(&self) -> ChannelId {
        self.config.id
    }

    /// The meter.
    pub fn meter(&self) -> &Entity<MeterView> {
        &self.meter
    }

    /// How many effects are active on every route.
    pub fn effects(&self) -> usize {
        self.effects
    }

    /// Whether the routes are measured for it now.
    pub fn is_measuring(&self) -> bool {
        self.levels.is_some()
    }

    /// Shows the channel as it is now, and the routes.
    pub fn set_channel(&mut self, config: ChannelConfig, place: Place, cx: &mut Context<Self>) {
        if self.config != config || self.place != place {
            (self.config, self.place) = (config, place);
            self.dim_meter(cx);
            cx.notify();
        }
        let effects = active_effects(&self.services, ChainTarget::Channel(self.config.id));
        if std::mem::replace(&mut self.effects, effects) != effects {
            cx.notify();
        }
        self.look(cx);
    }

    /// Reads the routes again.
    fn look(&mut self, cx: &mut Context<Self>) {
        let routes = Routes::read(&self.services);
        if self.routes != routes {
            self.routes = routes;
            self.dim_meter(cx);
            self.measure(cx);
            cx.notify();
        }
    }

    /// Follows the level from now on, or stops.
    pub fn set_live(&mut self, live: bool, cx: &mut Context<Self>) {
        self.is_live = live;
        self.measure(cx);
    }

    /// Reads the level while it is seen and there can be one.
    fn measure(&mut self, cx: &mut Context<Self>) {
        let wanted = self.is_live && self.is_in_sight && self.routes.is_on();
        if !wanted {
            if self.levels.take().is_some() {
                self.meter.update(cx, MeterView::rest);
            }
        } else if self.levels.is_none() {
            let levels = self.services.routes.subscribe_strip_meter();
            self.levels = Some(bridge::deliver(levels, cx, |this, batch, cx| {
                if let Some(level) = batch.last() {
                    let follow = |meter: &mut MeterView, cx: &mut Context<MeterView>| {
                        meter.follow(*level, Instant::now(), cx);
                    };
                    this.meter.update(cx, follow);
                }
            }));
        }
    }

    /// Sees whether the strip is scrolled away.
    fn watch(cx: &Context<Self>) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        canvas(
            move |bounds, window, cx| {
                let is_in_sight = window.content_mask().bounds.intersects(&bounds);
                if this
                    .upgrade()
                    .is_none_or(|this| this.read(cx).is_in_sight == is_in_sight)
                {
                    return;
                }
                // A view cannot be changed while it is drawn.
                window.defer(cx, move |_, cx| {
                    // Fails when the strip is gone.
                    let _ = this.update(cx, |this, cx| {
                        this.is_in_sight = is_in_sight;
                        this.measure(cx);
                    });
                });
            },
            |_, (), _, _| {},
        )
        .absolute()
        .inset_0()
    }

    /// Lies down for a narrow page, or stands up.
    pub fn set_narrow(&mut self, narrow: bool, cx: &mut Context<Self>) {
        if self.narrow != narrow {
            self.narrow = narrow;
            let axis = axis_of(narrow);
            self.meter.update(cx, |meter, cx| meter.set_axis(axis, cx));
            cx.notify();
        }
    }

    /// Whether nothing is heard of the routes, as far as this strip knows.
    fn is_quiet(&self) -> bool {
        self.config.muted || !self.routes.is_on()
    }

    fn dim_meter(&self, cx: &mut Context<Self>) {
        let is_quiet = self.is_quiet();
        (self.meter).update(cx, |meter, cx| meter.set_dimmed(is_quiet, cx));
    }

    fn level(&self) -> f32 {
        self.config.send(MixId::Monitor).gain_db
    }

    fn set_level(&mut self, db: f32, cx: &mut Context<Self>) {
        // Both faders of the channel go together.
        self.act(cx, |mixer, id| mixer.set_fader(id, MixId::Monitor, db));
        self.services.audio.tell_route_master();
    }

    fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        let muted = !self.config.muted;
        self.act(cx, |mixer, id| mixer.set_muted(id, muted));
        self.services.audio.tell_route_master();
    }

    /// Takes the strip off the page. The level and the mute go on.
    fn hide(&mut self, cx: &mut Context<Self>) {
        // The keyboard goes to a neighbor, as long as it is known which that is.
        cx.emit(StripEvent::FocusStep(match self.place.next {
            Some(_) => 1,
            None => -1,
        }));
        self.act(cx, |mixer, id| mixer.set_hidden(id, true));
        cx.emit(StripEvent::Rearranged);
    }

    /// Opens a part of the page App Router.
    fn open(&self, part: &str) {
        open_router(&self.services, part);
    }

    /// Lets the user type the level in place of its number.
    fn type_level(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.typing = Some(Typing::open(
            decibels(self.level()),
            window,
            cx,
            |this: &Self| this.typing.as_ref(),
            |this, typed, enter, window, cx| {
                this.typing = None;
                if let Some(db) = typed.and_then(|typed| parse_level(&typed)) {
                    this.set_level(db, cx);
                }
                if enter {
                    this.focus.focus(window, cx);
                }
            },
        ));
        cx.notify();
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let stroke = &event.keystroke;
        let modifiers = stroke.modifiers;
        if self.typing.is_some() {
            // What is typed is for the field.
            if stroke.key == "escape" {
                self.typing = None;
                self.focus.focus(window, cx);
                cx.notify();
                cx.stop_propagation();
            }
            return;
        }
        if modifiers.control || modifiers.platform || modifiers.function {
            return;
        }
        if builtin_keys::MUTE_MONITOR.pressed(stroke) {
            self.toggle_mute(cx);
        } else if builtin_keys::OPEN_EFFECTS.pressed(stroke) {
            cx.emit(StripEvent::OpenEffects);
        } else if !self.on_strip_key(stroke, window, cx) {
            return;
        }
        cx.stop_propagation();
    }

    fn fader(&self, axis: Axis, cx: &Context<Self>) -> impl IntoElement {
        let this = cx.weak_entity();
        let db = self.level();
        let fader = Fader::new(
            "fader",
            format!("{}, level of all routes", self.config.name),
            db,
            format!("{} dB", decibels(db)),
            Scale::LEVEL,
            axis,
        )
        .dimmed(self.is_quiet())
        .tab_index(1)
        .on_change(move |db, _, cx| {
            // Fails only when the channel is gone.
            let _ = this.update(cx, |this, cx| this.set_level(db, cx));
        });
        div()
            .id("level-of-all")
            .map(|this| match axis {
                Axis::Vertical => this.h_full(),
                Axis::Horizontal => this.w_full(),
            })
            .steady_tooltip(|window, cx| {
                let what = "The level of all routes. Each route's own volume comes first. Together \
                            they reach 200 % at most.";
                Tooltip::new(what).build(window, cx)
            })
            .child(fader)
    }

    /// The level as a number, which opens a field, or that field.
    fn readout(&self, cx: &Context<Self>) -> Div {
        let tokens = cx.tokens();
        let label = format!("{}, level of all routes", self.config.name);
        let content = match &self.typing {
            Some(typing) => div()
                .keeps_field_menu()
                .child(typing.field("level-input", label).text_size(u(text::SMALL)))
                .into_any_element(),
            None => value_button(
                "level",
                label,
                format!("{} dB", decibels(self.level())),
                match self.is_quiet() {
                    true => tokens.text_tertiary,
                    false => tokens.text_secondary,
                },
                2,
                cx,
            )
            .text_size(u(text::SMALL))
            .line_height(u(16.0))
            .map(|this| match self.narrow {
                true => this.text_right(),
                false => this.text_center(),
            })
            .on_click(cx.listener(|this, _, window, cx| {
                cx.stop_propagation();
                this.type_level(window, cx);
            }))
            .test_support()
            .into_any_element(),
        };
        div().w(u(FLAT_LEVEL)).flex_none().child(content)
    }

    fn mute_button(&self, cx: &Context<Self>) -> IconToggle {
        let muted = self.config.muted;
        let label = match muted {
            true => "Let the routes sound again",
            false => "Mute all routes",
        };
        IconToggle::new("mute", mute_icon(muted), label)
            .builtin_key(&builtin_keys::MUTE_MONITOR, cx)
            .on(muted)
            .on_color(cx.tokens().danger)
            .tab_index(3)
            .on_click(cx.listener(|this, _, _, cx| this.toggle_mute(cx)))
    }

    fn effects_button(&self, cx: &Context<Self>) -> IconToggle {
        IconToggle::new("effects", "audio-waveform", effects_tip())
            .name("Effects")
            .builtin_key(&builtin_keys::OPEN_EFFECTS, cx)
            .count(self.effects)
            .tab_index(7)
            .on_click(cx.listener(|_, _, _, cx| cx.emit(StripEvent::OpenEffects)))
    }

    fn menu_button(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        Button::new("channel-menu")
            .ghost()
            .xsmall()
            .tab_index(8)
            .icon(icon("ellipsis", 14.0, cx.tokens().text_secondary))
            .tooltip("More")
            .accessibility_label(format!("More for {}", self.config.name))
            .dropdown_menu(move |menu, window, cx| match this.upgrade() {
                Some(this) => Self::menu(&this, menu, window, cx),
                None => menu,
            })
    }

    fn menu(
        this: &Entity<Self>,
        menu: PopupMenu,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let quiet = cx.tokens().text_secondary;
        let (muted, level) = {
            let this = this.read(cx);
            (this.config.muted, this.level())
        };
        let entry = |title: &'static str, name: &str| {
            PopupMenuItem::new(title).icon(icon(name, 14.0, quiet))
        };
        let rename = keyed_item("Rename\u{2026}", builtin_keys::RENAME_CHANNEL.shown(cx));
        let effects = keyed_item("Effects", builtin_keys::OPEN_EFFECTS.shown(cx));
        let mute = keyed_item("Mute", builtin_keys::MUTE_MONITOR.shown(cx));
        let menu = menu
            .item(does(this, entry("Open App Router", ICON), |this, _, _| {
                this.open(View::Routes.part());
            }))
            .item(does(
                this,
                entry("Open Apps", "app-window"),
                |this, _, _| {
                    this.open(View::Apps.part());
                },
            ))
            .item(does(
                this,
                entry("Add route\u{2026}", "plus"),
                |this, _, _| {
                    this.open("routes/add");
                },
            ))
            .separator()
            .item(does(
                this,
                rename.icon(icon("pencil", 14.0, quiet)),
                |this, window, cx| this.rename(window, cx),
            ));
        let menu = look_items(this, Some((ICON, "App Router")), menu, window, cx)
            .separator()
            .item(does(this, effects, |_, _, cx| {
                cx.emit(StripEvent::OpenEffects);
            }))
            .item(does(this, mute.checked(muted), |this, _, cx| {
                this.toggle_mute(cx);
            }))
            .item(does(
                this,
                PopupMenuItem::new("Set to 0 dB").disabled(level == 0.0),
                |this, _, cx| this.set_level(0.0, cx),
            ))
            .separator();
        move_items(this, menu, cx).separator().item(does(
            this,
            PopupMenuItem::new("Hide from the Mixer"),
            |this, _, cx| this.hide(cx),
        ))
    }

    fn title(&self, cx: &App) -> Div {
        title(&self.config, self.is_quiet(), cx)
    }

    fn icon(&self, cx: &App) -> impl IntoElement + use<> {
        let color = match self.routes {
            Routes::None => cx.tokens().text_tertiary,
            _ => color_of(&self.config, cx),
        };
        icon(self.config.icon.as_deref().unwrap_or(ICON), 16.0, color)
    }

    /// How the routes are doing, which leads to them.
    fn line(&self, cx: &Context<Self>) -> impl Styled + IntoElement + use<> {
        let tokens = cx.tokens();
        let (line, detail, tone) = self.routes.line();
        let detail = SharedString::from(detail);
        div()
            .id("routes")
            .role(Role::Button)
            .aria_label(format!("{line}. Open the App Router"))
            .test_support()
            .tab_index(1)
            .min_w_0()
            .truncate()
            .cursor_pointer()
            .text_size(u(text::SMALL))
            .line_height(u(16.0))
            .text_color(match tone {
                Tone::Problem => tokens.danger,
                Tone::Warning => tokens.warning,
                Tone::Quiet => tokens.text_tertiary,
            })
            .hover(|style| style.text_color(tokens.text))
            .active(|style| style.text_color(tokens.text_secondary))
            .focus_visible(|style| style.underline())
            .on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.open(View::Routes.part());
            }))
            .steady_tooltip(move |window, cx| Tooltip::new(detail.clone()).build(window, cx))
            .child(line)
    }

    /// What stands in place of the meter while there is nothing to measure. As narrow as it must be beside
    /// a vertical fader.
    fn add_button(&self, cx: &Context<Self>) -> Button {
        let button = match self.narrow {
            true => text_button("add-route", Some("plus"), "Add route", cx),
            false => Button::new("add-route")
                .outline()
                .small()
                .w(u(ADD))
                .h(u(64.0))
                .accessibility_label("Add route")
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .text_size(u(text::SMALL))
                        .line_height(u(16.0))
                        .child(icon("plus", 14.0, cx.tokens().text_secondary))
                        .children(["Add", "route"]),
                ),
        };
        button.tab_index(1).on_click(cx.listener(|this, _, _, cx| {
            cx.stop_propagation();
            this.open("routes/add");
        }))
    }

    /// Standing next to the others. Everything is as high as it is there, so that the faders stand on one
    /// line.
    fn render_tall(&self, cx: &Context<Self>) -> Div {
        let row = || div().flex().justify_center();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(tall_header(
                header(self, cx),
                self.icon(cx),
                self.menu_button(cx),
                self.title(cx),
                self.line(cx),
            ))
            .child(div().h(u(HEAD)).flex_none())
            .child(
                row()
                    .flex_1()
                    .min_h(u(96.0))
                    .pt(u(4.0))
                    .pb(u(8.0))
                    .gap(u(4.0))
                    .map(|this| match self.routes {
                        Routes::None => this.child(self.fader(Axis::Vertical, cx)).child(
                            div()
                                .h_full()
                                .flex()
                                .items_center()
                                .child(self.add_button(cx)),
                        ),
                        _ => this
                            // Keeps the fader in the middle.
                            .child(div().w(u(meter::THICKNESS)))
                            .child(self.fader(Axis::Vertical, cx))
                            .child(div().h_full().py(u(6.0)).child(self.meter.clone())),
                    }),
            )
            .child(row().h(u(18.0)).items_center().child(self.readout(cx)))
            .child(row().mt(u(2.0)).child(self.mute_button(cx)))
            .child(row().mt(u(8.0)).child(self.effects_button(cx)))
    }

    /// Lying above the others, for a narrow page.
    fn render_flat(&self, cx: &Context<Self>) -> Div {
        let below = div().pl(u(IconToggle::SIZE + 14.0));
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(u(4.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(u(2.0))
                    .child(
                        header(self, cx)
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(u(8.0))
                            .child(
                                div()
                                    .w(u(IconToggle::SIZE))
                                    .flex()
                                    .justify_center()
                                    .child(self.icon(cx)),
                            )
                            .child(self.title(cx).truncate().flex_none().max_w(relative(0.6)))
                            .child(self.line(cx)),
                    )
                    .child(self.effects_button(cx))
                    .child(self.menu_button(cx)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .child(div().w(u(IconToggle::SIZE)).flex_none())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(self.fader(Axis::Horizontal, cx)),
                    )
                    .child(self.readout(cx))
                    .child(self.mute_button(cx)),
            )
            .child(match self.routes {
                Routes::None => below.flex().child(self.add_button(cx)),
                _ => below
                    .pr(u(FLAT_LEVEL + IconToggle::SIZE + 22.0))
                    .child(self.meter.clone()),
            })
    }
}

/// What the effects are for, and what they cost.
fn effects_tip() -> String {
    let what = "Effects for every route";
    match EFFECTS_DELAY_MS {
        Some(delay) => format!("{what}. While there are any, routes are about {delay} ms late"),
        None => what.to_owned(),
    }
}

impl Render for RouterStrip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        frame(self, cx)
            .relative()
            .on_key_down(cx.listener(Self::on_key))
            .child(Self::watch(cx))
            .child(match self.narrow {
                true => self.render_flat(cx),
                false => self.render_tall(cx),
            })
            .entry_menu_of(
                cx.weak_entity(),
                None,
                |this, window, cx| this.focus.focus(window, cx),
                Self::menu,
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::ServiceId;
    use core::prelude::v1::test;
    use deck_routing::{AudioRoute, DeckSound, RouteDestination, RouteDevice, RouteSource};

    fn route(title: &str, health: RouteHealth) -> RouteInfo {
        let destination = RouteDestination::Output {
            device: RouteDevice::default(),
        };
        let sound = DeckSound::Soundboard;
        let mut route = AudioRoute::new(title, RouteSource::Deck { sound }, destination);
        route.enabled = health != RouteHealth::Off;
        RouteInfo {
            route,
            title: title.into(),
            source: String::new(),
            destination: String::new(),
            health,
            warning: None,
            effects_problem: None,
            microphone: None,
        }
    }

    #[test]
    fn the_line_says_how_the_routes_are_doing() {
        let failed = || RouteHealth::Failed {
            problem: "It goes in a circle.".into(),
            fix: None,
        };
        let waiting = || RouteHealth::Waiting("Discord".into());
        let line = |health: Vec<RouteHealth>| {
            let routes = health.into_iter().map(|health| route("One", health));
            let routes = Routes::of(&routes.collect::<Vec<_>>(), true, None);
            let (line, detail, tone) = routes.line();
            let is_trouble = tone == Tone::Problem;
            assert_eq!(detail.contains("One: It goes in a circle."), is_trouble);
            (line, routes.is_on())
        };
        use RouteHealth::{Active, Off};
        assert_eq!(line(vec![]), ("No routes".into(), false));
        assert_eq!(line(vec![Active]), ("1 route".into(), true));
        let three = line(vec![Active, waiting(), Active]);
        assert_eq!(three, ("3 routes".into(), true));
        let two = line(vec![Active, Off, waiting()]);
        assert_eq!(two, ("2 of 3 on".into(), true));
        assert_eq!(line(vec![Off, Off]), ("0 of 2 on".into(), false));
        let one = line(vec![Off, failed(), Active]);
        assert_eq!(one, ("1 does not work".into(), true));
        assert_eq!(line(vec![failed(); 2]).0, "2 do not work");
    }

    #[test]
    fn the_line_says_which_routes_have_no_effects() {
        let mut routes = vec![
            route("One", RouteHealth::Active),
            route("Two", RouteHealth::Active),
        ];
        // Something else that the page of the routes warns of is no matter of the strip.
        routes[0].warning = Some("People in the call may hear themselves.".into());
        let line = |routes: &[RouteInfo]| Routes::of(routes, true, None).line();
        assert_eq!(line(&routes).0, "2 routes");
        routes[1].effects_problem = Some("It is heard without them.".into());
        let (text, detail, tone) = line(&routes);
        assert_eq!(text, "1 without effects");
        assert_eq!(detail, "Two: It is heard without them.");
        assert_eq!(tone, Tone::Warning);
        routes[0].health = RouteHealth::Failed {
            problem: "No.".into(),
            fix: None,
        };
        assert_eq!(line(&routes).0, "1 does not work");
    }

    #[test]
    fn the_line_says_why_there_are_no_sounds() {
        let routes = [route("One", RouteHealth::Off)];
        let line = |is_enabled, down| {
            let routes = Routes::of(&routes, is_enabled, down);
            assert!(!routes.is_on());
            routes.line()
        };
        assert_eq!(line(false, None).0, "Off");
        let starting = line(true, Some(ServiceError::Starting(ServiceId::Routing)));
        assert_eq!(
            (starting.0.as_str(), starting.2),
            ("Starting\u{2026}", Tone::Quiet)
        );
        let error = ServiceError::Unavailable {
            service: ServiceId::Routing,
            problem: "PipeWire does not run.".into(),
            fix: Some("Start it.".into()),
        };
        let (line, detail, tone) = line(true, Some(error));
        assert_eq!((line.as_str(), tone), ("Not available", Tone::Problem));
        assert_eq!(detail, "PipeWire does not run. Start it.");
    }
}
