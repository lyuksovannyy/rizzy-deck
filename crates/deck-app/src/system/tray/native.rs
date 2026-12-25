//! The Windows notification area and the macOS menu bar. Not run on either yet.

use super::{Item, MENU, Status, TrayError, images};
use crate::services::Request;
use deck_core::color::Rgb;
use deck_core::flume::Sender;
use std::sync::Arc;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

/// The tray icon, removed when dropped. Lives on the main thread, whose event loop serves it.
pub struct Tray {
    icon: TrayIcon,
}

impl Tray {
    /// Shows the icon. Call this on the main thread, with the event loop running.
    pub fn new(color: Rgb, requests: Sender<Request>) -> Result<Self, TrayError> {
        let fail = |error: &dyn std::fmt::Display| TrayError(error.to_string());
        let menu = Menu::new();
        for entry in MENU {
            match entry {
                Some(item) => {
                    menu.append(&MenuItem::with_id(item.label(), item.label(), true, None))
                }
                None => menu.append(&PredefinedMenuItem::separator()),
            }
            .map_err(|error| fail(&error))?;
        }
        let icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            // On macOS a click opens the menu, as every menu bar icon does.
            .with_menu_on_left_click(cfg!(target_os = "macos"))
            .with_tooltip(deck_core::APP_NAME)
            .with_icon(image(color)?)
            .build()
            .map_err(|error| fail(&error))?;

        MenuEvent::set_event_handler(Some(Arc::new({
            let requests = requests.clone();
            move |event: MenuEvent| {
                let chosen = MENU
                    .into_iter()
                    .flatten()
                    .find(|item| event.id() == item.label());
                if let Some(item) = chosen {
                    item.send(&requests);
                }
            }
        })));
        TrayIconEvent::set_event_handler(Some(move |event| {
            if !cfg!(target_os = "macos")
                && let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = event
            {
                Item::Window.send(&requests);
            }
        }));
        Ok(Self { icon })
    }

    /// Whether the user can see the icon. Both systems always have a place for one.
    pub fn status(&self) -> Status {
        Status::Shown
    }

    /// Redraws the icon in another color.
    pub fn set_color(&self, color: Rgb) {
        let result = image(color).and_then(|image| {
            self.icon
                .set_icon(Some(image))
                .map_err(|error| TrayError(error.to_string()))
        });
        if let Err(error) = result {
            log::warn!("{error}");
        }
    }
}

fn image(color: Rgb) -> Result<Icon, TrayError> {
    // Both systems scale one image: 32 pixels suit a 200 % display.
    let image = images(color)
        .into_iter()
        .find(|image| image.size == 32)
        .ok_or_else(|| TrayError("no icon of the right size".into()))?;
    Icon::from_rgba(image.rgba, image.size, image.size)
        .map_err(|error| TrayError(error.to_string()))
}
