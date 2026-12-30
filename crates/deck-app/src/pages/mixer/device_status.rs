//! How the device of a channel or a mix is doing: its delay beside its name, a quiet mark while its sound
//! breaks up or is converted, and the details in a popover.

use crate::services::Services;
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{does, icon};
use deck_audio::{DeviceId, Endpoint, MixerHandle, StreamState, StreamStatus};
use deck_core::media::AudioFormat;
use deck_core::platform::Platform;
use deck_routing::RoutingConfig;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::component::popover::Popover;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// How far back dropouts count.
const RECENT: Duration = Duration::from_secs(60);
/// So many of them are no accident any more.
const REPEATED: u64 = 3;

/// What the routing knows of the device at an end of a virtual cable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CableEnd {
    /// The [`DeviceId::name`].
    name: String,
    /// Why its sound is converted, with what helps.
    format: Option<SharedString>,
    /// Why its driver should be another one.
    driver: Option<SharedString>,
}

/// The ends of all virtual cables that are installed. Cheap.
pub fn cable_ends(services: &Services) -> Vec<CableEnd> {
    let Ok(graph) = services.routing.graph() else {
        return Vec::new();
    };
    let cables = services.settings.get::<RoutingConfig>().cables(&graph);
    let ends = cables.iter().flat_map(|cable| {
        let format = cable.format_advice(&graph, AudioFormat::STEREO_48K);
        let driver = cable.driver_advice(&graph);
        let (format, driver) = (format.map(Into::into), driver.map(Into::into));
        let nodes = [cable.sink, cable.source].into_iter().flatten();
        nodes
            .filter_map(|node| graph.node(node))
            .map(move |node| CableEnd {
                name: node.name.clone(),
                format: format.clone(),
                driver: driver.clone(),
            })
            .collect::<Vec<_>>()
    });
    ends.collect()
}

/// Counts how often the sound broke up lately.
#[derive(Debug, Default)]
struct Dropouts {
    device: Option<DeviceId>,
    total: u64,
    /// The last look.
    seen: Option<Instant>,
    recent: VecDeque<(Instant, u64)>,
}

impl Dropouts {
    /// Takes the number since the stream was opened, and returns that of the last minute. What was before
    /// the first look is not known to be recent, and neither is what came while nobody looked for longer.
    fn follow(&mut self, device: &DeviceId, total: u64, now: Instant) -> u64 {
        if self.device.as_ref() != Some(device) {
            *self = Self {
                device: Some(device.clone()),
                total,
                ..Self::default()
            };
        }
        // The stream was opened again if there are fewer than before.
        let new = total.checked_sub(self.total).unwrap_or(total);
        self.total = total;
        let before = self.seen.replace(now);
        let is_recent = before.is_some_and(|at| now.saturating_duration_since(at) < RECENT);
        if new > 0 && is_recent {
            self.recent.push_back((now, new));
        }
        (self.recent).retain(|(at, _)| now.saturating_duration_since(*at) < RECENT);
        self.recent.iter().map(|(_, count)| count).sum()
    }
}

/// What is shown of a device that runs.
#[derive(Debug, Clone, PartialEq)]
struct Shown {
    name: SharedString,
    format: AudioFormat,
    /// In milliseconds.
    delay: u64,
    drift: i32,
    dropouts: u64,
    recent: u64,
    /// Sound that was thrown away, in milliseconds.
    lost: u64,
    cable: Option<CableEnd>,
}

impl Shown {
    fn new(status: &StreamStatus, recent: u64, cables: &[CableEnd]) -> Option<Self> {
        let StreamState::Running {
            device,
            name,
            format,
        } = &status.state
        else {
            return None;
        };
        // Rounded up, so that something never looks like nothing.
        let rate = u64::from(format.sample_rate.max(1));
        Some(Self {
            name: name.clone().into(),
            format: *format,
            delay: status.latency.as_micros().div_ceil(1_000) as u64,
            // A few parts more or less are noise.
            drift: (status.drift_ppm + 5 * status.drift_ppm.signum()) / 10 * 10,
            dropouts: status.underruns,
            recent,
            lost: (status.dropped_frames * 1_000).div_ceil(rate),
            cable: cables.iter().find(|end| end.name == device.name()).cloned(),
        })
    }

    fn breaks_up(&self) -> bool {
        self.recent >= REPEATED
    }

    /// What is wrong, each with what to try.
    fn warnings(&self, platform: Platform) -> Vec<SharedString> {
        let mut warnings = Vec::new();
        if self.breaks_up() {
            warnings.push(self.dropout_advice(platform).into());
        }
        let format = self.cable.as_ref().and_then(|cable| cable.format.clone());
        warnings.extend(format);
        warnings
    }

    fn dropout_advice(&self, platform: Platform) -> String {
        let what = format!(
            "The sound broke up {} times in the last minute.",
            self.recent
        );
        let how = match (&self.cable, platform) {
            (Some(_), Platform::Windows) => {
                "Raise the latency of the cable one step in its control panel, and close programs that \
                 keep the computer busy."
            }
            (_, Platform::Windows) => {
                "Close programs that keep the computer busy, connect the device to another USB port or \
                 by wire, and update its driver."
            }
            (_, Platform::MacOs) => {
                "Close applications that keep the computer busy, and connect the device directly or by \
                 wire."
            }
            _ => {
                "Close programs that keep the computer busy, connect the device to another USB port or \
                 by wire, or give PipeWire a larger quantum."
            }
        };
        format!("{what} {how}")
    }

    /// The one line of the tooltip.
    fn line(&self) -> String {
        let dropouts = match self.recent {
            0 => "no dropouts lately".to_owned(),
            1 => "1 dropout in the last minute".to_owned(),
            count => format!("{count} dropouts in the last minute"),
        };
        format!("{}: {} ms delay, {dropouts}", self.name, self.delay)
    }

    fn rows(&self) -> Vec<(&'static str, String)> {
        let AudioFormat {
            sample_rate,
            channels,
        } = self.format;
        let channels = match channels {
            1 => "1 channel".to_owned(),
            2 => "stereo".to_owned(),
            count => format!("{count} channels"),
        };
        vec![
            ("Format", format!("{sample_rate} Hz, {channels}")),
            ("Delay", format!("{} ms", self.delay)),
            (
                "Clock",
                match self.drift {
                    0 => "As fast as the computer's".to_owned(),
                    drift => format!("{drift:+} ppm beside the computer's"),
                },
            ),
            (
                "Dropouts",
                match self.dropouts {
                    0 => "None".to_owned(),
                    all => format!("{all}, {} in the last minute", self.recent),
                },
            ),
            (
                "Thrown away",
                match self.lost {
                    0 => "Nothing".to_owned(),
                    lost => format!("{lost} ms of sound"),
                },
            ),
        ]
    }
}

/// How the device of a channel or a mix is doing. Nothing while none runs.
pub struct DeviceStatus {
    endpoint: Endpoint,
    /// The delay stands beside the mark. Otherwise there is only the mark, and only when it is needed.
    with_delay: bool,
    shown: Option<Shown>,
    dropouts: Dropouts,
    open: bool,
}

impl DeviceStatus {
    /// Knows nothing before the first [look](Self::look).
    pub fn new(endpoint: Endpoint, with_delay: bool) -> Self {
        Self {
            endpoint,
            with_delay,
            shown: None,
            dropouts: Dropouts::default(),
            open: false,
        }
    }

    /// Asks the mixer again. About once a second while somebody looks at the page.
    pub fn look(
        &mut self,
        mixer: Option<&MixerHandle>,
        cables: &[CableEnd],
        now: Instant,
        cx: &mut Context<Self>,
    ) {
        let status = mixer.map(|mixer| mixer.stream_status(self.endpoint));
        self.show(&status.unwrap_or_default(), cables, now, cx);
    }

    /// Shows this status. Public for tests and pictures, which have no device that breaks up.
    pub fn show(
        &mut self,
        status: &StreamStatus,
        cables: &[CableEnd],
        now: Instant,
        cx: &mut Context<Self>,
    ) {
        let recent = match &status.state {
            StreamState::Running { device, .. } => {
                self.dropouts.follow(device, status.underruns, now)
            }
            _ => 0,
        };
        let shown = Shown::new(status, recent, cables);
        if self.shown != shown {
            self.open &= shown.is_some();
            self.shown = shown;
            cx.notify();
        }
    }

    /// Whether a device runs, so that there is something to tell.
    fn is_known(&self) -> bool {
        self.shown.is_some()
    }

    /// The item that opens the details, for the menu of the channel or the mix.
    pub fn menu_item(this: &Entity<Self>, cx: &App) -> PopupMenuItem {
        let is_known = this.read(cx).is_known();
        let item = PopupMenuItem::new("Device details").disabled(!is_known);
        does(this, item, |this, _, cx| this.open(cx))
    }

    /// Opens the details, if a device runs.
    pub fn open(&mut self, cx: &mut Context<Self>) {
        self.open = self.is_known();
        cx.notify();
    }

    /// The details that are open, as text, for tests.
    pub fn details(&self) -> Option<Vec<String>> {
        let shown = self.shown.as_ref().filter(|_| self.open)?;
        let rows = shown.rows().into_iter();
        let rows = rows.map(|(name, value)| format!("{name}: {value}"));
        let warnings = shown.warnings(Platform::current()).into_iter();
        Some(rows.chain(warnings.map(String::from)).collect())
    }

    /// Whether the mark is there.
    pub fn is_marked(&self) -> bool {
        let shown = self.shown.as_ref();
        shown.is_some_and(|shown| !shown.warnings(Platform::current()).is_empty())
    }
}

fn render_details(shown: &Shown, cx: &App) -> Div {
    let tokens = cx.tokens();
    let row = |(name, value): (&'static str, String)| {
        div()
            .flex()
            .gap(u(12.0))
            .child(
                div()
                    .w(u(84.0))
                    .flex_none()
                    .text_color(tokens.text_tertiary)
                    .child(name),
            )
            .child(div().flex_1().min_w_0().child(value))
    };
    let warning = |text: SharedString| {
        div()
            .flex()
            .gap(u(8.0))
            .child(
                div()
                    .flex_none()
                    .pt(u(2.0))
                    .child(icon("triangle-alert", 14.0, tokens.warning)),
            )
            .child(div().flex_1().min_w_0().child(text))
    };
    let driver = shown.cable.as_ref().and_then(|cable| cable.driver.clone());
    div()
        .w(u(300.0))
        .flex()
        .flex_col()
        .gap(u(8.0))
        .text_size(u(text::SMALL))
        .line_height(u(18.0))
        .text_color(tokens.text)
        .child(
            div()
                .text_size(u(text::BODY))
                .font_weight(FontWeight::MEDIUM)
                .child(shown.name.clone()),
        )
        .children(shown.warnings(Platform::current()).into_iter().map(warning))
        .child(
            div()
                .flex()
                .flex_col()
                .children(shown.rows().into_iter().map(row)),
        )
        .children(driver.map(|driver| div().text_color(tokens.text_secondary).child(driver)))
}

impl Render for DeviceStatus {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens();
        let Some(shown) = self.shown.clone() else {
            return div();
        };
        let is_marked = self.is_marked();
        if !self.with_delay && !is_marked && !self.open {
            return div();
        }
        let line = SharedString::from(shown.line());
        let warnings = shown.warnings(Platform::current());
        let tooltip = match warnings.first() {
            Some(warning) => warning.clone(),
            None => line.clone(),
        };
        let mark = match (is_marked, self.with_delay) {
            (true, _) => Some(icon("triangle-alert", 14.0, tokens.warning)),
            (false, true) => None,
            (false, false) => Some(icon("info", 14.0, tokens.text_secondary)),
        };
        let face = div()
            .flex()
            .items_center()
            .gap(u(4.0))
            .text_size(u(text::SMALL))
            .text_color(tokens.text_tertiary)
            .children(mark)
            .when(self.with_delay, |face| {
                face.child(format!("{} ms", shown.delay))
            });
        let trigger = Button::new("device-status")
            .ghost()
            .xsmall()
            .child(face)
            .tooltip(tooltip)
            .accessibility_label(match is_marked {
                true => format!("{line}. Needs attention. Show details"),
                false => format!("{line}. Show details"),
            });
        div().flex_none().child(
            Popover::new("device-details")
                .anchor(Anchor::TopLeft)
                .open(self.open)
                .on_open_change(cx.listener(|this, open: &bool, _, cx| {
                    this.open = *open;
                    cx.notify();
                }))
                .trigger(trigger)
                .content(move |_, _, cx| {
                    div()
                        .id("device-details-content")
                        .test_support()
                        .child(render_details(&shown, cx))
                }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn status(underruns: u64) -> StreamStatus {
        StreamStatus {
            state: StreamState::Running {
                device: DeviceId::new("wasapi:cable"),
                name: "CABLE Input".into(),
                format: AudioFormat::STEREO_48K,
            },
            latency: Duration::from_micros(12_100),
            drift_ppm: 17,
            underruns,
            dropped_frames: 1,
        }
    }

    #[test]
    fn only_repeated_dropouts_of_the_last_minute_count() {
        let mut dropouts = Dropouts::default();
        let (cable, other) = (DeviceId::new("a:cable"), DeviceId::new("a:other"));
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        assert_eq!(dropouts.follow(&cable, 40, at(0)), 0, "from before");
        assert_eq!(dropouts.follow(&cable, 41, at(1)), 1);
        assert_eq!(dropouts.follow(&cable, 43, at(50)), 3);
        assert_eq!(dropouts.follow(&cable, 43, at(62)), 2);
        // Opened again.
        assert_eq!(dropouts.follow(&cable, 1, at(63)), 3);
        assert_eq!(dropouts.follow(&other, 7, at(64)), 0);
        assert_eq!(dropouts.follow(&other, 7, at(200)), 0);
        // The page was not open for an hour.
        assert_eq!(dropouts.follow(&other, 50, at(3800)), 0);
        assert_eq!(dropouts.follow(&other, 51, at(3801)), 1);
    }

    #[test]
    fn a_device_that_breaks_up_says_what_to_try() {
        let shown = |recent, cables: &[CableEnd]| Shown::new(&status(9), recent, cables).unwrap();
        for recent in [0, REPEATED - 1] {
            assert!(shown(recent, &[]).warnings(Platform::Windows).is_empty());
        }
        let cable = CableEnd {
            name: "cable".into(),
            format: None,
            driver: Some("old".into()),
        };
        for platform in [Platform::Windows, Platform::MacOs, Platform::Linux] {
            let warnings = shown(REPEATED, &[]).warnings(platform);
            assert_eq!(warnings.len(), 1);
            assert!(warnings[0].contains("3 times") && !warnings[0].contains("cable"));
        }
        let of_cable = shown(REPEATED, std::slice::from_ref(&cable));
        assert!(of_cable.warnings(Platform::Windows)[0].contains("latency of the cable"));
        // An old driver is no trouble by itself.
        let calm = shown(0, std::slice::from_ref(&cable));
        assert!(calm.warnings(Platform::Windows).is_empty());
        let converts = CableEnd {
            format: Some("converted".into()),
            ..cable
        };
        assert_eq!(
            shown(0, &[converts]).warnings(Platform::Windows),
            ["converted"]
        );
    }

    #[test]
    fn a_status_is_told_in_words() {
        let shown = Shown::new(&status(9), 1, &[]).unwrap();
        assert_eq!(
            shown.line(),
            "CABLE Input: 13 ms delay, 1 dropout in the last minute"
        );
        let rows: Vec<_> = shown.rows().into_iter().map(|(_, value)| value).collect();
        assert_eq!(
            rows,
            [
                "48000 Hz, stereo",
                "13 ms",
                "+20 ppm beside the computer's",
                "9, 1 in the last minute",
                "1 ms of sound"
            ]
        );
        assert_eq!(Shown::new(&StreamStatus::default(), 0, &[]), None);
    }
}
