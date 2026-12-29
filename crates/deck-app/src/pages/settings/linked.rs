//! Settings that another page edits, and those that are a device of this computer.

use crate::pages::Page as _;
use crate::pages::app_router::{AppRouterPage, View};
use crate::services::{Request, Services, names_of};
use deck_ai::AiSettings;
use deck_core::command::Invocation;
use deck_core::toml::Value;
use deck_routing::{DeviceRef, Direction, RoutingConfig, default_rules};
use gpui_kit::{App, SharedString};

/// A page that has the editor of a setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Owner {
    AiProviders,
    AppRouter,
    Scan,
}

impl Owner {
    /// Who edits the setting with this id, if it is not the settings page.
    pub fn of(setting: &str) -> Option<Self> {
        Some(match setting {
            "ai.providers" | "ai.default_provider" | "ai.default_model" | "ai.system_prompt" => {
                Self::AiProviders
            }
            "routing.channels"
            | "routing.marked_cables"
            | "routing.rules"
            | "routing.default_rules"
            | "routing.routes" => Self::AppRouter,
            "scan.languages" => Self::Scan,
            _ => return None,
        })
    }

    pub const fn button(self) -> &'static str {
        match self {
            Self::AiProviders => "Edit in AI Providers",
            Self::AppRouter => "Edit in App Router",
            Self::Scan => "Edit in Scan",
        }
    }

    /// Opens its editor, at the part with this setting.
    pub fn open(self, setting: &str, cx: &App) {
        Services::global(cx).request(match self {
            Self::AiProviders => Request::Invoke(Invocation::new("ai.providers")),
            Self::AppRouter => Request::OpenAt {
                page: AppRouterPage::ID.into(),
                part: match setting {
                    "routing.routes" => View::Routes.part().into(),
                    _ => View::Apps.part().into(),
                },
            },
            Self::Scan => Request::OpenPage("scan".into()),
        });
    }
}

/// The value of a setting that has an [`Owner`], in a few words.
pub(super) fn summary(setting: &str, cx: &App) -> SharedString {
    let settings = &Services::global(cx).settings;
    let count = |count: usize, one: &str| match count {
        0 => "None".to_owned(),
        1 => format!("1 {one}"),
        count => format!("{count} {one}s"),
    };
    let ai = || settings.get::<AiSettings>();
    let routing = || settings.get::<RoutingConfig>();
    let or = |text: String, empty: &str| match text.trim() {
        "" => empty.to_owned(),
        text => text.lines().next().unwrap_or_default().to_owned(),
    };
    match setting {
        "ai.providers" => {
            let providers = ai().providers;
            let on = providers.iter().filter(|provider| provider.enabled).count();
            format!("{on} of {} on", providers.len())
        }
        "ai.default_provider" => {
            let ai = ai();
            let id = ai.default_provider.trim();
            let named = ai.providers.iter().find(|provider| provider.id == id);
            let name = named.map(|provider| provider.name.clone());
            or(
                name.filter(|name| !name.is_empty())
                    .unwrap_or(id.to_owned()),
                "Automatic",
            )
        }
        "ai.default_model" => or(ai().default_model, "Provider's default"),
        "ai.system_prompt" => or(ai().system_prompt, "None"),
        "routing.channels" => count(routing().channels.len(), "channel"),
        "routing.marked_cables" => count(routing().marked_cables.len(), "cable"),
        "routing.routes" => count(routing().routes.len(), "route"),
        "routing.rules" => count(routing().rules.len(), "rule"),
        "routing.default_rules" => {
            let known = routing().default_rules;
            let on = default_rules().filter(|rule| known.is_on(rule)).count();
            match on {
                0 => "Off".to_owned(),
                on => format!("{on} of {} on", default_rules().count()),
            }
        }
        "scan.languages" => match &Services::global(cx).scan.languages()[..] {
            [] => "None chosen".to_owned(),
            chosen => names_of(chosen),
        },
        _ => String::new(),
    }
    .into()
}

/// A setting that holds a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct DeviceSetting {
    direction: Direction,
    /// Whether the deck's own devices can be chosen, in which case it holds a [`DeviceRef`] and not
    /// a name.
    with_own: bool,
}

/// A device to choose: the value for the setting, `None` for its default, and the name.
pub(super) type Device = (Option<String>, SharedString);

impl DeviceSetting {
    /// Whether the setting with this id holds a device.
    pub fn of(setting: &str) -> Option<Self> {
        let (direction, with_own) = match setting {
            "routing.stream_endpoint" | "routing.microphone_sink" => (Direction::Playback, false),
            "routing.microphone_source" => (Direction::Recording, false),
            "routing.default_sink" => (Direction::Playback, true),
            "routing.default_source" => (Direction::Recording, true),
            _ => return None,
        };
        Some(Self {
            direction,
            with_own,
        })
    }

    /// What leaving the setting empty means.
    fn unset(self) -> SharedString {
        match self.with_own {
            true => "Do not change".into(),
            false => "Automatic".into(),
        }
    }

    /// The name of the stored value, also of a device that is not there now.
    pub fn name(self, value: Option<&Value>, cx: &App) -> SharedString {
        let Some(text) = value
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
        else {
            return self.unset();
        };
        if !self.with_own {
            return text.to_owned().into();
        }
        let own = self.own(cx);
        match text.parse() {
            Ok(DeviceRef::Device(name)) => name.into(),
            _ => own
                .into_iter()
                .find(|(value, _)| value.as_deref() == Some(text))
                .map_or_else(|| text.to_owned().into(), |(_, name)| name),
        }
    }

    /// The deck's own devices.
    fn own(self, cx: &App) -> Vec<Device> {
        let device = |device: DeviceRef, name: String| (Some(device.to_string()), name.into());
        if self.direction == Direction::Recording {
            return vec![device(DeviceRef::Microphone, "Virtual microphone".into())];
        }
        let config = Services::global(cx).settings.get::<RoutingConfig>();
        let channels = config
            .channels
            .into_iter()
            .filter(|channel| channel.enabled);
        channels
            .map(|channel| {
                let name = format!("{} (mixer channel)", channel.name);
                device(DeviceRef::Channel(channel.id), name)
            })
            .chain([device(DeviceRef::Stream, "Stream output".into())])
            .collect()
    }

    /// Everything there is to choose now, with the stored value even if it is gone.
    pub fn choices(self, value: Option<&Value>, cx: &App) -> Vec<Device> {
        let mut list = vec![(None, self.unset())];
        if self.with_own {
            list.extend(self.own(cx));
        }
        // Without an audio server there is nothing more to offer.
        if let Ok(graph) = Services::global(cx).routing.graph() {
            for node in graph.devices(self.direction) {
                let name = node.label().to_owned();
                let value = match self.with_own {
                    true => DeviceRef::Device(name.clone()).to_string(),
                    false => name.clone(),
                };
                list.push((Some(value), name.into()));
            }
        }
        let stored = value
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty());
        if let Some(stored) = stored
            && list
                .iter()
                .all(|(value, _)| value.as_deref() != Some(stored))
        {
            list.push((Some(stored.to_owned()), self.name(value, cx)));
        }
        list
    }
}
