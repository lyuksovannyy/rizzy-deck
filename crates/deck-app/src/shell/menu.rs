//! The menu bar of macOS. Without one the system has nothing to handle its usual shortcuts with,
//! such as hiding the application.

use super::main_window::{CloseWindow, NextPage, OpenPalette, OpenSettings, PreviousPage, Quit};
use crate::builtin_keys;
use crate::pages;
use crate::services::{Request, Services};
use gpui_kit::component::input::{Copy, Cut, Paste, Redo, SelectAll, Undo};
use gpui_kit::*;

actions!(
    menu,
    [
        /// Hides the application.
        Hide,
        /// Hides every other application.
        HideOthers,
        /// Shows the applications that were hidden.
        ShowAll,
        /// Puts the window into the Dock.
        Minimize,
        /// Makes the window as large as the screen, or as it was.
        Zoom,
    ]
);

/// Opens the main window at a page.
#[derive(Clone, PartialEq, Action)]
#[action(namespace = menu, no_json)]
struct OpenPage(SharedString);

/// Installs the menus. They show the shortcuts that are bound by now.
pub(super) fn install(cx: &mut App) {
    cx.bind_keys([
        // Quitting works without a window, too.
        builtin_keys::QUIT.bind(Quit, None, cx),
        builtin_keys::OPEN_SETTINGS.bind(OpenSettings, None, cx),
        builtin_keys::HIDE.bind(Hide, None, cx),
        builtin_keys::HIDE_OTHERS.bind(HideOthers, None, cx),
        builtin_keys::MINIMIZE.bind(Minimize, None, cx),
    ]);
    fn ask(request: Request, cx: &App) {
        Services::global(cx).request(request);
    }
    // The main window handles some of these itself while it has the keyboard.
    cx.on_action(|_: &Quit, cx| ask(Request::Quit, cx));
    cx.on_action(|_: &OpenSettings, cx| ask(Request::OpenSetting(None), cx));
    cx.on_action(|_: &OpenPalette, cx| ask(Request::ShowPalette, cx));
    cx.on_action(|page: &OpenPage, cx| ask(Request::OpenPage(page.0.to_string()), cx));
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &Minimize, cx| on_window(cx, Window::minimize_window));
    cx.on_action(|_: &Zoom, cx| on_window(cx, Window::zoom_window));
    cx.set_menus(menus());
}

fn on_window(cx: &mut App, change: fn(&Window)) {
    if let Some(window) = cx.active_window() {
        // The window is in use while it handles the keys.
        cx.defer(move |cx| {
            // Fails when it is closing.
            let _ = window.update(cx, |_, window, _| change(window));
        });
    }
}

fn menus() -> Vec<Menu> {
    let line = MenuItem::separator;
    let mut view = vec![
        MenuItem::action("Command Palette", OpenPalette),
        line(),
        MenuItem::action("Next Page", NextPage),
        MenuItem::action("Previous Page", PreviousPage),
        line(),
    ];
    let pages = pages::all().iter();
    view.extend(pages.map(|page| MenuItem::action(page.title, OpenPage(page.id.into()))));
    vec![
        Menu::new("Rizzy Deck").items([
            MenuItem::action("Settings\u{2026}", OpenSettings),
            line(),
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            line(),
            MenuItem::action("Hide Rizzy Deck", Hide),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::action("Show All", ShowAll),
            line(),
            MenuItem::action("Quit Rizzy Deck", Quit),
        ]),
        Menu::new("Edit").items([
            MenuItem::os_action("Undo", Undo, OsAction::Undo),
            MenuItem::os_action("Redo", Redo, OsAction::Redo),
            line(),
            MenuItem::os_action("Cut", Cut, OsAction::Cut),
            MenuItem::os_action("Copy", Copy, OsAction::Copy),
            MenuItem::os_action("Paste", Paste, OsAction::Paste),
            line(),
            MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
        ]),
        Menu::new("View").items(view),
        Menu::new("Window").items([
            MenuItem::action("Minimize", Minimize),
            MenuItem::action("Zoom", Zoom),
            line(),
            MenuItem::action("Close Window", CloseWindow),
        ]),
    ]
}

#[cfg(test)]
mod tests {
    use super::{OpenPage, Request, Services, install, menus};
    use crate::app;
    use deck_core::paths::Paths;
    use deck_core::settings::SettingsStore;
    use gpui_kit::{AppContext as _, MenuItem, TestAppContext};

    #[gpui_kit::test]
    fn the_menus_work_without_a_window(cx: &mut TestAppContext) {
        let paths = Paths::with_root("/nowhere");
        let (services, requests) = Services::new(paths, SettingsStore::in_memory());
        cx.update(|cx| app::install(services, requests, cx));
        cx.update(install);
        let names: Vec<_> = menus().into_iter().map(|menu| menu.name).collect();
        assert_eq!(names, ["Rizzy Deck", "Edit", "View", "Window"]);
        assert!(cx.windows().is_empty());
        cx.update(|cx| cx.dispatch_action(&OpenPage("mixer".into())));
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 1);
    }

    /// An entry that nothing handles is gray in the menu.
    #[gpui_kit::test]
    fn every_entry_has_a_handler(cx: &mut TestAppContext) {
        let paths = Paths::with_root("/nowhere");
        let (services, requests) = Services::new(paths, SettingsStore::in_memory());
        cx.update(|cx| app::install(services, requests, cx));
        cx.update(install);
        cx.update(|cx| Services::global(cx).request(Request::OpenPage("mixer".into())));
        cx.run_until_parked();
        let window = cx.windows()[0];
        let of_the_field = ["Undo", "Redo", "Cut", "Copy", "Paste", "Select All"];
        cx.update_window(window, |_, window, cx| {
            for item in menus().into_iter().flat_map(|menu| menu.items) {
                if let MenuItem::Action { name, action, .. } = item
                    && !of_the_field.contains(&name.as_ref())
                {
                    assert!(window.is_action_available(&*action, cx), "{name}");
                }
            }
        })
        .unwrap();
    }
}
