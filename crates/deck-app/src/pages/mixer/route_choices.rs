//! What a route can start and end at, as entries of a list to choose from.

use crate::pages::macros::picker::Choice;
use crate::palette::app_image;
use crate::services::{RouteHealth, Services};
use deck_palette::apps::{App, Launch};
use deck_routing::{
    AppRef, AudioRoute, DeckSound, Direction, Graph, Node, RouteDestination, RouteDevice,
    RouteSource, RoutingConfig, is_routable,
};
use gpui_kit::SharedString;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// How old the list of installed applications may be, which the icons come from.
const FRESH: Duration = Duration::from_secs(600);
/// What a new virtual microphone is called unless the user says otherwise.
const MICROPHONE: &str = "Route Microphone";

/// Something to choose, and why it cannot be.
#[derive(Debug, Clone, PartialEq)]
pub struct Offer<T> {
    /// The end of the route.
    pub end: T,
    /// How it looks in the list.
    pub choice: Choice,
    /// Why no route can be made with it.
    pub problem: Option<SharedString>,
}

/// Everything there is to choose from.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Offers {
    /// Where a sound can come from.
    pub sources: Vec<Offer<RouteSource>>,
    /// Who can hear it.
    pub destinations: Vec<Offer<RouteDestination>>,
}

/// The applications with a stream in this direction, each with its streams.
fn apps(graph: &Graph, direction: Direction) -> Vec<(AppRef, Vec<&Node>)> {
    let mut apps: Vec<(AppRef, Vec<&Node>)> = Vec::new();
    let streams = graph.streams(direction);
    let own = std::process::id();
    for stream in streams.filter(|stream| is_routable(stream, own) && !stream.captures_monitor) {
        let app = AppRef::of(stream);
        match apps.iter_mut().find(|(known, _)| *known == app) {
            Some((_, streams)) => streams.push(stream),
            None => apps.push((app, vec![stream])),
        }
    }
    apps.sort_by_key(|(app, _)| app.label().to_lowercase());
    apps
}

/// Whether an installed application is the one that a stream belongs to. The names of streams are
/// not those of the menu, so its program and the id of its entry count as well.
fn is_app(installed: &App, app: &AppRef) -> bool {
    let known = [app.label(), app.binary.as_str()];
    let same = |name: &str| {
        let name = name.strip_suffix(".desktop").unwrap_or(name);
        let short = name.rsplit(['/', '.', '\\']).next().unwrap_or(name);
        known.iter().any(|known| {
            let known = known.strip_suffix(".exe").unwrap_or(known);
            !known.is_empty()
                && (known.eq_ignore_ascii_case(name) || known.eq_ignore_ascii_case(short))
        })
    };
    let program = match &installed.launch {
        Launch::Command(command) => Path::new(&command.program).file_stem(),
        Launch::Open(path) => path.file_stem(),
    };
    let program = program.map(|name| name.to_string_lossy());
    same(&installed.name) || same(&installed.id) || program.is_some_and(|name| same(&name))
}

/// The picture of an application, from the menu of the system. Looks through a list, so not while
/// something is drawn.
pub fn image_of(services: &Services, app: &AppRef) -> Option<Arc<Path>> {
    let apps = services.finder.engine().apps();
    apps.refresh_if_older(FRESH);
    let apps = apps.get();
    app_image(apps.iter().find(|installed| is_app(installed, app))?)
}

struct Catalog<'a> {
    services: &'a Services,
    config: &'a RoutingConfig,
    graph: &'a Graph,
}

/// What a device or a sound is drawn with.
pub fn source_icon(source: &RouteSource) -> &'static str {
    match source {
        RouteSource::App { .. } => "app-window",
        RouteSource::Input { .. } => "mic",
        RouteSource::Output { .. } => "audio-lines",
        RouteSource::Deck { sound } => match sound {
            DeckSound::Stream => "radio",
            DeckSound::Monitor => "headphones",
            DeckSound::Microphone => "mic-vocal",
            DeckSound::Soundboard => "music",
            DeckSound::Channel(_) => "sliders-vertical",
        },
    }
}

/// The same for a destination.
pub fn destination_icon(destination: &RouteDestination) -> &'static str {
    match destination {
        RouteDestination::App { .. } => "app-window",
        RouteDestination::Microphone { .. } => "mic",
        RouteDestination::Output { .. } => "speaker",
    }
}

impl Catalog<'_> {
    fn image(&self, app: &AppRef) -> Option<Arc<Path>> {
        image_of(self.services, app)
    }

    /// The devices that are not the deck's own, after the default one.
    fn devices(&self, direction: Direction) -> Vec<(RouteDevice, String)> {
        let default = self.graph.default_device(direction);
        let detail = default.map_or_else(|| "None now".to_owned(), |d| d.label().to_owned());
        let foreign = self.graph.devices(direction);
        let foreign = foreign.filter(|device| device.owner.is_none());
        std::iter::once((RouteDevice::default(), detail))
            .chain(foreign.map(|device| (RouteDevice::of(device), String::new())))
            .collect()
    }

    fn sources(&self, single_streams: bool) -> Vec<Offer<RouteSource>> {
        const APPS: &str = "Applications that play";
        let mut list = Vec::new();
        let mut add = |end: RouteSource, detail: String, section: &str, image| {
            let route = AudioRoute::new("", end.clone(), microphone(MICROPHONE));
            let title = route.source_label(self.config);
            list.push(offer(
                list.len(),
                title,
                detail,
                source_icon(&end),
                image,
                section,
                end,
            ));
        };
        let playing = apps(self.graph, Direction::Playback);
        for (app, streams) in &playing {
            let detail = match streams.as_slice() {
                [one] if one.media_name != app.label() => one.media_name.clone(),
                [_] => String::new(),
                many => format!("Everything it plays, {} streams", many.len()),
            };
            let source = RouteSource::App {
                app: app.clone(),
                title: None,
            };
            add(source, detail, APPS, self.image(app));
        }
        if single_streams {
            for (app, streams) in &playing {
                let mut titles: Vec<&str> = streams.iter().map(|s| s.media_name.as_str()).collect();
                titles.retain(|title| !title.is_empty() && *title != app.label());
                titles.sort_unstable();
                titles.dedup();
                for title in titles {
                    let source = RouteSource::App {
                        app: app.clone(),
                        title: Some(title.to_owned()),
                    };
                    add(source, String::new(), "One stream alone", self.image(app));
                }
            }
        }
        let sounds = [
            (DeckSound::Microphone, "Your changed voice"),
            (DeckSound::Soundboard, "The sounds that others hear"),
            (DeckSound::Stream, "What the audience hears"),
            (DeckSound::Monitor, "What you hear"),
        ];
        for (sound, detail) in sounds {
            add(
                RouteSource::Deck { sound },
                detail.into(),
                "Rizzy Deck",
                None,
            );
        }
        for channel in self
            .config
            .channels
            .iter()
            .filter(|channel| channel.enabled)
        {
            let sound = DeckSound::Channel(channel.id.clone());
            let detail = "What applications play into it".to_owned();
            add(RouteSource::Deck { sound }, detail, "Rizzy Deck", None);
        }
        for (device, detail) in self.devices(Direction::Recording) {
            add(
                RouteSource::Input { device },
                detail,
                "Microphones and inputs",
                None,
            );
        }
        for (device, detail) in self.devices(Direction::Playback) {
            let section = "Everything that plays on an output";
            add(RouteSource::Output { device }, detail, section, None);
        }
        list
    }

    fn destinations(&self) -> Vec<Offer<RouteDestination>> {
        const MICROPHONES: &str = "A microphone that any application can choose";
        let mut list = Vec::new();
        let mut add = |end: RouteDestination, title: Option<&str>, detail: &str, section, image| {
            let source = RouteSource::Deck {
                sound: DeckSound::Stream,
            };
            let label = AudioRoute::new("", source, end.clone()).destination_label();
            let title = title.map_or(label, str::to_owned);
            let icon = destination_icon(&end);
            list.push(offer(
                list.len(),
                title,
                detail.to_owned(),
                icon,
                image,
                section,
                end,
            ));
        };
        let to = |app: &AppRef| RouteDestination::App {
            app: app.clone(),
            keep_microphone: false,
        };
        let recording = apps(self.graph, Direction::Recording);
        for (app, _) in &recording {
            let detail = "Hears it as its microphone";
            add(
                to(app),
                None,
                detail,
                "Applications that record",
                self.image(app),
            );
        }
        let playing = apps(self.graph, Direction::Playback);
        for (app, _) in playing
            .iter()
            .filter(|(app, _)| recording.iter().all(|r| r.0 != *app))
        {
            let detail = "As soon as it records";
            add(
                to(app),
                None,
                detail,
                "Applications that do not record now",
                self.image(app),
            );
        }
        let mut names: Vec<&str> = Vec::new();
        for route in &self.config.routes {
            if let RouteDestination::Microphone { name } = &route.destination
                && !names.contains(&name.trim())
            {
                names.push(name.trim());
                add(
                    microphone(name.trim()),
                    None,
                    "Used by another route",
                    MICROPHONES,
                    None,
                );
            }
        }
        if !names.contains(&MICROPHONE) {
            let detail = "Or type a name";
            add(
                microphone(MICROPHONE),
                Some("New virtual microphone"),
                detail,
                MICROPHONES,
                None,
            );
        }
        for (device, detail) in self.devices(Direction::Playback) {
            add(
                RouteDestination::Output { device },
                None,
                &detail,
                "Outputs",
                None,
            );
        }
        list
    }
}

/// A virtual microphone with this name.
pub fn microphone(name: &str) -> RouteDestination {
    RouteDestination::Microphone {
        name: name.trim().to_owned(),
    }
}

fn offer<T>(
    index: usize,
    title: String,
    detail: String,
    icon: &'static str,
    image: Option<Arc<Path>>,
    section: &str,
    end: T,
) -> Offer<T> {
    Offer {
        end,
        choice: Choice {
            id: format!("#{index}"),
            title: title.into(),
            detail: detail.into(),
            icon: icon.into(),
            image,
            section: section.to_owned().into(),
        },
        problem: None,
    }
}

/// Everything that a route could start and end at, and with the other end chosen, what is wrong with
/// each. Asks the router for every pair, so not on the main thread.
pub fn look(services: &Services, draft: &Draft) -> Offers {
    let config: RoutingConfig = services.settings.get();
    let Ok(graph) = services.routing.graph() else {
        return Offers::default();
    };
    let capabilities = (services.routing).with_router(|router| router.backend().capabilities());
    let catalog = Catalog {
        services,
        config: &config,
        graph: &graph,
    };
    let single_streams = capabilities.is_ok_and(|able| able.port_links);
    let mut offers = Offers {
        sources: catalog.sources(single_streams),
        destinations: catalog.destinations(),
    };
    let problem_of = |source: &RouteSource, destination: &RouteDestination| {
        let route = draft.route(source.clone(), destination.clone());
        let error = services.routes.check(&route).err()?;
        Some(SharedString::from(explain(&error)))
    };
    if let Some(destination) = &draft.destination {
        for offer in &mut offers.sources {
            offer.problem = problem_of(&offer.end, destination);
        }
    }
    if let Some(source) = &draft.source {
        for offer in &mut offers.destinations {
            offer.problem = problem_of(source, &offer.end);
        }
    }
    offers
}

/// Why a route is refused, with what helps.
pub fn explain(error: &crate::services::RoutingServiceError) -> String {
    match error {
        crate::services::RoutingServiceError::Routing(error) => match RouteHealth::failed(error) {
            RouteHealth::Failed { problem, fix } => match fix {
                Some(fix) => format!("{problem} {fix}"),
                None => problem,
            },
            _ => error.to_string(),
        },
        other => other.to_string(),
    }
}

/// A route that is being made or changed.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Draft {
    /// The route that is changed; `None` for a new one.
    pub of: Option<AudioRoute>,
    /// Its source, once chosen.
    pub source: Option<RouteSource>,
    /// Its destination, once chosen.
    pub destination: Option<RouteDestination>,
    /// For a destination that is an application.
    pub keep_microphone: bool,
    /// For a source that is an application.
    pub keep_audible: bool,
}

impl Draft {
    /// A new route, or the change of one.
    pub fn new(of: Option<AudioRoute>) -> Self {
        let source = of.as_ref().map(|route| route.source.clone());
        let destination = of.as_ref().map(|route| route.destination.clone());
        Self {
            keep_microphone: matches!(
                destination,
                Some(RouteDestination::App {
                    keep_microphone: true,
                    ..
                })
            ),
            keep_audible: of.as_ref().is_none_or(|route| route.keep_audible),
            of,
            source,
            destination,
        }
    }

    /// The route from here to there, with everything else as it is.
    fn route(&self, source: RouteSource, mut destination: RouteDestination) -> AudioRoute {
        if let RouteDestination::App {
            keep_microphone, ..
        } = &mut destination
        {
            *keep_microphone = self.keep_microphone;
        }
        let mut route = match &self.of {
            Some(route) => AudioRoute {
                source,
                destination,
                ..route.clone()
            },
            None => AudioRoute::new("", source, destination),
        };
        route.keep_audible = self.keep_audible;
        route
    }

    /// The route, once both ends are chosen.
    pub fn finished(&self) -> Option<AudioRoute> {
        Some(self.route(self.source.clone()?, self.destination.clone()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use deck_palette::open::CommandLine;

    fn installed(name: &str, id: &str, program: &str) -> App {
        App {
            id: id.into(),
            name: name.into(),
            description: String::new(),
            keywords: Vec::new(),
            icon: None,
            path: None,
            launch: Launch::Command(CommandLine::new(program, Vec::<String>::new())),
            actions: Vec::new(),
        }
    }

    #[test]
    fn installed_applications_are_found_by_any_of_their_names() {
        let app = |name: &str, binary: &str| AppRef {
            name: name.into(),
            binary: binary.into(),
        };
        let firefox = installed(
            "Firefox",
            "org.mozilla.firefox.desktop",
            "/usr/lib/firefox/run",
        );
        assert!(is_app(&firefox, &app("Firefox", "")));
        assert!(is_app(&firefox, &app("AudioIPC Server", "firefox")));
        let discord = installed("Discord Chat", "a.desktop", "/usr/bin/Discord");
        assert!(is_app(&discord, &app("WEBRTC VoiceEngine", "Discord")));
        assert!(!is_app(&discord, &app("Spotify", "spotify")));
        assert!(!is_app(&discord, &app("", "")));
    }

    #[test]
    fn a_change_keeps_what_is_not_asked_for() {
        let source = RouteSource::Deck {
            sound: DeckSound::Stream,
        };
        let mut old = AudioRoute::new("1", source, microphone("Radio"));
        (old.volume, old.name) = (40, "Mine".into());
        let mut draft = Draft::new(Some(old.clone()));
        assert_eq!(draft.finished(), Some(old.clone()));
        let app = AppRef {
            name: "Discord".into(),
            binary: String::new(),
        };
        draft.keep_microphone = true;
        draft.destination = Some(RouteDestination::App {
            app,
            keep_microphone: false,
        });
        let new = draft.finished().unwrap();
        assert_eq!((new.volume, &*new.name, &*new.id), (40, "Mine", "1"));
        assert!(matches!(
            new.destination,
            RouteDestination::App {
                keep_microphone: true,
                ..
            }
        ));
        assert_eq!(Draft::new(None).finished(), None);
    }
}
