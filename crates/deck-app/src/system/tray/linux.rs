//! StatusNotifierItem.

use super::{Item, MENU, TrayError, images};
use crate::services::Request;
use deck_core::color::Rgb;
use deck_core::flume::{self, Sender};
use ksni::blocking::TrayMethods as _;
use std::thread;

/// The tray icon, removed when dropped.
pub struct Tray {
    colors: Sender<Rgb>,
}

impl Tray {
    /// Shows the icon. Talks to D-Bus on a thread of its own, so a slow bus does not hold up the
    /// start; a failure there is logged.
    pub fn new(color: Rgb, requests: Sender<Request>) -> Result<Self, TrayError> {
        let (colors, changes) = flume::unbounded();
        thread::Builder::new()
            .name("tray".into())
            .spawn(move || {
                let item = StatusItem {
                    icons: pixmaps(color),
                    requests,
                };
                let handle = match item.assume_sni_available(true).spawn() {
                    Ok(handle) => handle,
                    Err(error) => {
                        log::warn!("{}", TrayError(error.to_string()));
                        return;
                    }
                };
                while let Ok(color) = changes.recv() {
                    let color = changes.try_iter().last().unwrap_or(color);
                    handle.update(|item: &mut StatusItem| item.icons = pixmaps(color));
                }
                handle.shutdown().wait();
            })
            .map_err(|error| TrayError(error.to_string()))?;
        Ok(Self { colors })
    }

    /// Redraws the icon in another color.
    pub fn set_color(&self, color: Rgb) {
        // The thread has already logged why it is gone.
        let _ = self.colors.send(color);
    }
}

struct StatusItem {
    icons: Vec<ksni::Icon>,
    requests: Sender<Request>,
}

impl ksni::Tray for StatusItem {
    fn id(&self) -> String {
        "rizzy-deck".into()
    }

    fn title(&self) -> String {
        "rizzy-deck".into()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        self.icons.clone()
    }

    fn activate(&mut self, _x: i32, _y: i32, _token: Option<String>) {
        Item::Window.send(&self.requests);
    }

    fn secondary_activate(&mut self, _x: i32, _y: i32, _token: Option<String>) {
        Item::Palette.send(&self.requests);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        MENU.into_iter()
            .map(|entry| match entry {
                Some(item) => ksni::menu::StandardItem {
                    label: item.label().into(),
                    activate: Box::new(move |tray: &mut Self, _| item.send(&tray.requests)),
                    ..Default::default()
                }
                .into(),
                None => ksni::MenuItem::Separator,
            })
            .collect()
    }
}

/// The icon as the protocol wants it: ARGB in network byte order.
fn pixmaps(color: Rgb) -> Vec<ksni::Icon> {
    images(color)
        .into_iter()
        .map(|mut image| {
            for pixel in image.rgba.as_chunks_mut::<4>().0 {
                pixel.rotate_right(1);
            }
            ksni::Icon {
                width: image.size as i32,
                height: image.size as i32,
                data: image.rgba,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ksni::Tray as _;

    #[test]
    fn the_menu_and_the_icon_act_through_requests() {
        let (requests, received) = flume::unbounded();
        let mut item = StatusItem {
            icons: pixmaps(Rgb::new(1, 2, 3)),
            requests,
        };
        item.activate(0, 0, None);
        assert!(matches!(received.recv(), Ok(Request::ShowWindow)));
        assert_eq!(item.menu().len(), MENU.len());
        for entry in item.menu() {
            if let ksni::MenuItem::Standard(entry) = entry {
                (entry.activate)(&mut item, None);
            }
        }
        let sent: Vec<_> = received.try_iter().collect();
        assert!(matches!(
            sent[..],
            [Request::ShowPalette, Request::ShowWindow, Request::Quit]
        ));
    }

    #[test]
    fn pixmaps_are_argb() {
        let icon = &pixmaps(Rgb::new(1, 2, 3))[0];
        assert_eq!(icon.data.len(), 16 * 16 * 4);
        assert_eq!(&icon.data[1..4], [1, 2, 3]);
    }
}
