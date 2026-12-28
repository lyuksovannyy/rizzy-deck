//! Which sound goes where: the routes from one application or device to another, the applications that
//! play and record, the rules for them, and the devices that they see.

pub mod apps;
pub mod route_choices;
pub mod route_editor;
pub mod routes;

use super::Page;
use crate::builtin_keys;
use crate::shell::page_width;
use crate::ui::{ActionTooltip as _, PageScaffold, Segmented};
use apps::Apps;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use routes::RoutesView;

/// Below this width of the page, in design pixels, a row takes several lines.
const NARROW: f32 = 560.0;

const CONTEXT: &str = "AppRouter";

actions!(
    app_router,
    [
        /// Opens the editor for a new route.
        AddRoute,
        /// Opens the editor for a new rule.
        AddRule,
    ]
);

/// The views of the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    /// Which sound is sent to whom, next to the mixer.
    Routes,
    /// Which application plays where.
    Apps,
}

impl View {
    const ALL: [Self; 2] = [Self::Routes, Self::Apps];

    const fn title(self) -> &'static str {
        match self {
            Self::Routes => "Routes",
            Self::Apps => "Apps",
        }
    }

    /// The part of the page that this view is, for [`Page::go_to`].
    pub const fn part(self) -> &'static str {
        match self {
            Self::Routes => "routes",
            Self::Apps => "apps",
        }
    }
}

/// The page's view.
pub struct AppRouterPage {
    view: View,
    routes: Entity<RoutesView>,
    apps: Entity<Apps>,
    visible: bool,
    focus: FocusHandle,
}

impl AppRouterPage {
    /// The view that is shown.
    pub fn view(&self) -> View {
        self.view
    }

    /// The routes.
    pub fn routes(&self) -> &Entity<RoutesView> {
        &self.routes
    }

    /// The applications, their rules and the devices.
    pub fn apps(&self) -> &Entity<Apps> {
        &self.apps
    }

    /// Shows another view.
    pub fn show(&mut self, view: View, cx: &mut Context<Self>) {
        self.view = view;
        self.update_life(cx);
        cx.notify();
    }

    /// Starts and stops what costs something, depending on what is on the screen.
    fn update_life(&mut self, cx: &mut Context<Self>) {
        let live = |view| self.visible && self.view == view;
        let (routes, apps) = (live(View::Routes), live(View::Apps));
        self.routes.update(cx, |view, cx| view.set_live(routes, cx));
        self.apps.update(cx, |view, cx| view.set_live(apps, cx));
    }

    fn views(&self, cx: &Context<Self>) -> Segmented {
        let this = cx.weak_entity();
        Segmented::new(
            "app-router-view",
            "View of the App Router",
            View::ALL.iter().map(|view| view.title().into()).collect(),
            View::ALL.iter().position(|view| *view == self.view),
        )
        .track_focus(&self.focus)
        .on_change(move |index, _, cx| {
            // Fails only while the window is being closed.
            let _ = this.update(cx, |this, cx| this.show(View::ALL[index], cx));
        })
    }
}

impl Page for AppRouterPage {
    const ID: &'static str = "app_router";
    const TITLE: &'static str = "App Router";
    const ICON: &'static str = "route";

    fn install(cx: &mut App) {
        // The same keys. Each does something only in its own view, and the other one is asked then.
        cx.bind_keys([
            builtin_keys::ADD_ROUTE.bind(AddRoute, Some(CONTEXT), cx),
            builtin_keys::ADD_RULE.bind(AddRule, Some(CONTEXT), cx),
        ]);
    }

    fn new(_: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            view: View::Routes,
            routes: cx.new(RoutesView::new),
            apps: cx.new(Apps::new),
            visible: false,
            focus: cx.focus_handle().tab_stop(true),
        }
    }

    fn shown(&mut self, visible: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.visible = visible;
        self.update_life(cx);
    }

    /// Its parts are `routes`, `routes/add`, `routes/<id>`, `apps` and `apps/device/<reference>`, where
    /// the reference is a [`DeviceRef`](deck_routing::DeviceRef) as rules have it.
    fn go_to(&mut self, part: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (view, rest) = part.split_once('/').unwrap_or((part, ""));
        let Some(view) = View::ALL.into_iter().find(|known| known.part() == view) else {
            log::debug!("the App Router has no part {part:?}");
            return;
        };
        self.show(view, cx);
        match view {
            View::Routes => self.routes.update(cx, |routes, cx| match rest {
                "" => {}
                "add" => routes.go_to_editor(window, cx),
                id => routes.go_to(id, window, cx),
            }),
            View::Apps => {
                let device = rest.strip_prefix("device/");
                if let Some(Ok(device)) = device.map(str::parse) {
                    self.apps
                        .update(cx, |apps, cx| apps.go_to(device, window, cx));
                }
            }
        }
    }

    fn initial_focus(&self) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }
}

impl Render for AppRouterPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = page_width(window);
        let narrow = width < NARROW;
        self.routes
            .update(cx, |routes, cx| routes.set_narrow(narrow, cx));
        self.apps
            .update(cx, |apps, cx| apps.set_width(width, narrow, cx));
        let (content, add) = match self.view {
            View::Routes => (
                self.routes.clone().into_any_element(),
                RoutesView::header_button(&self.routes, narrow, cx).map(|button| {
                    let title = builtin_keys::ADD_ROUTE.title;
                    button.tooltip_with_keys(title, &AddRoute, CONTEXT, cx)
                }),
            ),
            View::Apps => (
                self.apps.clone().into_any_element(),
                Apps::header_button(&self.apps, narrow, cx).map(|button| {
                    let title = builtin_keys::ADD_RULE.title;
                    button.tooltip_with_keys(title, &AddRule, CONTEXT, cx)
                }),
            ),
        };
        div()
            .key_context(CONTEXT)
            .size_full()
            .when(self.view == View::Routes, |this| {
                this.on_action(cx.listener(|this, _: &AddRoute, window, cx| {
                    this.routes.update(cx, |routes, cx| routes.add(window, cx));
                }))
            })
            .when(self.view == View::Apps, |this| {
                this.on_action(cx.listener(|this, _: &AddRule, window, cx| {
                    this.apps.update(cx, |apps, cx| apps.add(window, cx));
                }))
            })
            .child(
                PageScaffold::new(Self::TITLE)
                    .when_some(add, |this, button| this.action(button))
                    .views(self.views(cx))
                    .content(content),
            )
    }
}

#[cfg(test)]
mod tests {
    use crate::assets::{assert_icon_exists, icons_in};
    use core::prelude::v1::test;

    #[test]
    fn every_icon_exists() {
        let sources = [
            include_str!("apps/defaults.rs"),
            include_str!("apps/devices.rs"),
            include_str!("apps/mod.rs"),
            include_str!("apps/rule_editor.rs"),
            include_str!("apps/tile.rs"),
            include_str!("route_choices.rs"),
            include_str!("route_editor.rs"),
            include_str!("routes.rs"),
        ];
        let mut names: Vec<&str> = sources.into_iter().flat_map(icons_in).collect();
        assert!(names.contains(&"ellipsis"), "the search still finds them");
        // Chosen by a match.
        names.extend([
            "chevron-down",
            "chevron-right",
            "app-window",
            "audio-lines",
            "ear",
            "ear-off",
            "headphones",
            "mic",
            "mic-vocal",
            "monitor",
            "music",
            "radio",
            "route",
            "sliders-vertical",
            "speaker",
            "volume-2",
        ]);
        names.into_iter().for_each(assert_icon_exists);
    }
}
