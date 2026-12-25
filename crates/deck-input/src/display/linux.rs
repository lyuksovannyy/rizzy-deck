//! Displays on Linux: Wayland outputs, or RandR monitors on X11.

use super::{Display, Rect};
use crate::error::{InputError, Result};
use crate::session::Session;
use crate::wayland;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_output, wl_registry};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::xdg::xdg_output::zv1::client::{zxdg_output_manager_v1, zxdg_output_v1};
use wayland_protocols_plasma::output_order::v1::client::kde_output_order_v1;
use x11rb::connection::Connection as _;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _};
use x11rb::rust_connection::RustConnection;

/// Where the pointer is; see [`super::pointer_position`].
pub(super) fn pointer() -> Result<super::Point> {
    use crate::window::linux::{hyprland_pointer, kde_pointer};
    let session = Session::from_env();
    if session.is_x11() {
        let (connection, screen) = crate::x11::connect()?;
        let root = connection.setup().roots[screen].root;
        let pointer = connection.query_pointer(root).map_err(crate::x11::error)?;
        let pointer = pointer.reply().map_err(crate::x11::error)?;
        return Ok(super::Point {
            x: pointer.root_x.into(),
            y: pointer.root_y.into(),
        });
    }
    if session.wayland && session.hyprland.is_some() {
        return hyprland_pointer();
    }
    if session.wayland && session.is_kde() {
        return kde_pointer();
    }
    Err(InputError::unsupported(
        "finding the pointer",
        "this desktop tells programs only about their own windows; KDE Plasma and Hyprland tell more",
    ))
}

pub(super) fn displays() -> Result<Vec<Display>> {
    let session = Session::from_env();
    if session.wayland {
        return wayland_displays();
    }
    if session.x_display {
        let (connection, screen) = crate::x11::connect()?;
        return x11_displays(&connection, screen);
    }
    Err(InputError::unsupported(
        "display enumeration",
        "neither WAYLAND_DISPLAY nor DISPLAY is set, so there is no graphical session",
    ))
}

/// What the events of one `wl_output` and its `xdg_output` say.
#[derive(Debug, Default, Clone)]
struct Output {
    name: String,
    description: String,
    model: String,
    position: (i32, i32),
    mode: (i32, i32),
    rotated: bool,
    scale: i32,
    logical_position: Option<(i32, i32)>,
    logical_size: Option<(i32, i32)>,
}

impl Output {
    fn display(self, index: usize, primary: Option<&str>) -> Display {
        let (width, height) = if self.rotated {
            (self.mode.1, self.mode.0)
        } else {
            self.mode
        };
        let scale = f64::from(self.scale.max(1));
        // Without xdg_output the integer scale is the best guess.
        let (logical_width, logical_height) = match self.logical_size {
            Some((w, h)) => (f64::from(w), f64::from(h)),
            None => (f64::from(width) / scale, f64::from(height) / scale),
        };
        let (x, y) = self.logical_position.unwrap_or(self.position);
        let name = if self.name.is_empty() {
            format!("output-{}", index + 1)
        } else {
            self.name
        };
        Display {
            primary: primary == Some(name.as_str()),
            description: [self.description, self.model]
                .into_iter()
                .find(|text| !text.is_empty())
                .unwrap_or_else(|| name.clone()),
            name,
            rect: Rect {
                x: x.into(),
                y: y.into(),
                width: logical_width,
                height: logical_height,
            },
            pixel_width: width.max(0) as u32,
            pixel_height: height.max(0) as u32,
            scale: if logical_width > 0.0 {
                // The logical size is rounded to whole units, the scale to steps of 1/120.
                (f64::from(width) / logical_width * 120.0).round() / 120.0
            } else {
                scale
            },
        }
    }
}

#[derive(Default)]
struct State {
    outputs: Vec<Output>,
    order: Vec<String>,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
delegate_noop!(State: zxdg_output_manager_v1::ZxdgOutputManagerV1);

impl Dispatch<wl_output::WlOutput, usize> for State {
    fn event(
        state: &mut Self,
        _: &wl_output::WlOutput,
        event: wl_output::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(output) = state.outputs.get_mut(*index) else {
            return;
        };
        match event {
            wl_output::Event::Geometry {
                x,
                y,
                make,
                model,
                transform,
                ..
            } => {
                output.position = (x, y);
                output.model = format!("{make} {model}").trim().to_owned();
                use wl_output::Transform as T;
                output.rotated = matches!(
                    transform,
                    WEnum::Value(T::_90 | T::_270 | T::Flipped90 | T::Flipped270)
                );
            }
            wl_output::Event::Mode {
                flags: WEnum::Value(flags),
                width,
                height,
                ..
            } if flags.contains(wl_output::Mode::Current) => output.mode = (width, height),
            wl_output::Event::Scale { factor } => output.scale = factor,
            wl_output::Event::Name { name } => output.name = name,
            wl_output::Event::Description { description } => output.description = description,
            _ => {}
        }
    }
}

impl Dispatch<zxdg_output_v1::ZxdgOutputV1, usize> for State {
    fn event(
        state: &mut Self,
        _: &zxdg_output_v1::ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(output) = state.outputs.get_mut(*index) else {
            return;
        };
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => {
                output.logical_position = Some((x, y));
            }
            zxdg_output_v1::Event::LogicalSize { width, height } => {
                output.logical_size = Some((width, height));
            }
            zxdg_output_v1::Event::Name { name } => output.name = name,
            zxdg_output_v1::Event::Description { description } => output.description = description,
            _ => {}
        }
    }
}

impl Dispatch<kde_output_order_v1::KdeOutputOrderV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &kde_output_order_v1::KdeOutputOrderV1,
        event: kde_output_order_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let kde_output_order_v1::Event::Output { output_name } = event {
            state.order.push(output_name);
        }
    }
}

fn wayland_displays() -> Result<Vec<Display>> {
    let connection = wayland::connect()?;
    let (globals, mut queue) = registry_queue_init::<State>(&connection).map_err(wayland::error)?;
    let qh = queue.handle();
    let mut state = State::default();
    let xdg: Option<zxdg_output_manager_v1::ZxdgOutputManagerV1> =
        globals.bind(&qh, 1..=3, ()).ok();
    let _order: Option<kde_output_order_v1::KdeOutputOrderV1> = globals.bind(&qh, 1..=1, ()).ok();
    for global in globals.contents().clone_list() {
        if global.interface == wl_output::WlOutput::interface().name {
            let index = state.outputs.len();
            state.outputs.push(Output::default());
            let version = global.version.min(4);
            let output: wl_output::WlOutput =
                globals.registry().bind(global.name, version, &qh, index);
            if let Some(xdg) = &xdg {
                xdg.get_xdg_output(&output, &qh, index);
            }
        }
    }
    queue.roundtrip(&mut state).map_err(wayland::error)?;
    let primary = state.order.first().map(String::as_str);
    Ok(state
        .outputs
        .into_iter()
        .enumerate()
        .map(|(index, output)| output.display(index, primary))
        .collect())
}

/// The monitors of an X screen. Under Xwayland the coordinates are those of X11 windows, which can
/// differ from the compositor's.
pub(crate) fn x11_displays(connection: &RustConnection, screen: usize) -> Result<Vec<Display>> {
    use crate::x11::error;
    let root = connection.setup().roots[screen].root;
    let monitors = connection
        .randr_get_monitors(root, true)
        .map_err(error)?
        .reply()
        .map_err(error)?
        .monitors;
    let scale = xft_scale(connection, root);
    monitors
        .into_iter()
        .map(|monitor| {
            let name = connection
                .get_atom_name(monitor.name)
                .map_err(error)?
                .reply()
                .map_err(error)?
                .name;
            let name = String::from_utf8_lossy(&name).into_owned();
            Ok(Display {
                description: name.clone(),
                name,
                primary: monitor.primary,
                rect: Rect {
                    x: monitor.x.into(),
                    y: monitor.y.into(),
                    width: monitor.width.into(),
                    height: monitor.height.into(),
                },
                pixel_width: monitor.width.into(),
                pixel_height: monitor.height.into(),
                scale,
            })
        })
        .collect()
}

/// X11 has one scale for all monitors, in the `Xft.dpi` resource.
fn xft_scale(connection: &RustConnection, root: u32) -> f64 {
    connection
        .get_property(
            false,
            root,
            AtomEnum::RESOURCE_MANAGER,
            AtomEnum::STRING,
            0,
            1 << 20,
        )
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .and_then(|reply| parse_dpi(&String::from_utf8_lossy(&reply.value)))
        .map_or(1.0, |dpi| dpi / 96.0)
}

fn parse_dpi(resources: &str) -> Option<f64> {
    resources
        .lines()
        .find_map(|line| line.strip_prefix("Xft.dpi:"))
        .and_then(|value| value.trim().parse().ok())
        .filter(|dpi: &f64| dpi.is_finite() && *dpi > 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fractional_and_rotated_outputs() {
        let output = Output {
            name: "DP-2".into(),
            model: "ACME 27".into(),
            mode: (2560, 1440),
            rotated: true,
            scale: 2,
            logical_position: Some((1920, 0)),
            logical_size: Some((960, 1707)),
            ..Output::default()
        };
        let display = output.display(0, Some("DP-2"));
        assert!(display.primary);
        assert_eq!(display.description, "ACME 27");
        assert_eq!((display.pixel_width, display.pixel_height), (1440, 2560));
        assert_eq!(display.scale, 1.5);
        assert_eq!(display.rect.x, 1920.0);
    }

    #[test]
    fn outputs_without_xdg_output() {
        let output = Output {
            mode: (3840, 2160),
            scale: 2,
            position: (10, 20),
            ..Output::default()
        };
        let display = output.display(2, None);
        assert_eq!(display.name, "output-3");
        assert_eq!(display.rect.width, 1920.0);
        assert_eq!(display.rect.y, 20.0);
        assert_eq!(display.scale, 2.0);
    }

    #[test]
    fn dpi_comes_from_the_resources() {
        assert_eq!(parse_dpi("Xcursor.size:\t24\nXft.dpi:\t144\n"), Some(144.0));
        assert_eq!(parse_dpi("Xft.dpi: x"), None);
        assert_eq!(parse_dpi(""), None);
    }
}
