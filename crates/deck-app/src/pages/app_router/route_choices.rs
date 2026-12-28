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

/// What streams are called by the libraries that programs are made with. It says nothing about the
/// program.
const LIBRARIES: [&str; 5] = [
    "webrtc voiceengine",
    "chromium",
    "audioipc server",
    "sdl application",
    "playback",
];

/// The applications with a stream in this direction, each with its streams and with the name that
/// people know it by.
fn apps<'a>(
    graph: &'a Graph,
    direction: Direction,
    installed: &[App],
) -> Vec<(AppRef, Vec<&'a Node>)> {
    let mut apps: Vec<(AppRef, Vec<&Node>)> = Vec::new();
    let streams = graph.streams(direction);
    let own = std::process::id();
    for stream in streams.filter(|stream| is_routable(stream, own) && !stream.captures_monitor) {
        match apps.iter_mut().find(|(known, _)| known.matches(stream)) {
            Some((_, streams)) => streams.push(stream),
            None => apps.push((named(AppRef::of(stream), installed), vec![stream])),
        }
    }
    apps.sort_by_key(|(app, _)| app.label().to_lowercase());
    apps
}

/// An application with the name that it has in the menu of the system, instead of that of a stream:
/// Discord records as "WEBRTC VoiceEngine".
fn named(app: AppRef, installed: &[App]) -> AppRef {
    // Without a program of its own, the name is what it is found by.
    if !app.has_own_program() {
        return app;
    }
    let name = match find_app(installed, &app) {
        Some(known) => known.name.clone(),
        None if LIBRARIES.contains(&app.name.to_lowercase().as_str()) => {
            let binary = app.binary.as_str();
            binary.strip_suffix(".exe").unwrap_or(binary).to_owned()
        }
        None => return app,
    };
    AppRef { name, ..app }
}

/// Whether an installed application is called this, by its program or the id of its entry as well.
fn is_called(installed: &App, known: &str) -> bool {
    let known = known.strip_suffix(".exe").unwrap_or(known);
    let same = |name: &str| {
        let name = name.strip_suffix(".desktop").unwrap_or(name);
        let short = name.rsplit(['/', '.', '\\']).next().unwrap_or(name);
        !known.is_empty() && (known.eq_ignore_ascii_case(name) || known.eq_ignore_ascii_case(short))
    };
    let program = program_of(installed);
    same(&installed.name) || same(&installed.id) || program.is_some_and(|name| same(&name))
}

fn program_of(installed: &App) -> Option<String> {
    let program = match &installed.launch {
        Launch::Command(command) => Path::new(&command.program).file_stem(),
        Launch::Open(path) => path.file_stem(),
    };
    program.map(|name| name.to_string_lossy().into_owned())
}

/// The installed application that a stream belongs to. Its program tells, and the name of the stream
/// only if that says nothing.
fn find_app<'a>(installed: &'a [App], app: &AppRef) -> Option<&'a App> {
    let by = |known: &str| {
        installed
            .iter()
            .find(|installed| is_called(installed, known))
    };
    let by_program = app.has_own_program().then(|| by(&app.binary)).flatten();
    by_program.or_else(|| {
        let is_library = LIBRARIES.contains(&app.name.to_lowercase().as_str());
        by(&app.name).filter(|_| !(is_library && app.has_own_program()))
    })
}

/// The installed applications. Looks at the disk at times, so not while something is drawn.
pub(super) fn installed(services: &Services) -> Arc<Vec<App>> {
    let apps = services.finder.engine().apps();
    apps.refresh_if_older(FRESH);
    apps.get()
}

/// The picture of an application, from the menu of the system. Looks through a list, so not while
/// something is drawn.
pub fn image_of(services: &Services, app: &AppRef) -> Option<Arc<Path>> {
    app_image(find_app(&installed(services), app)?)
}

struct Catalog<'a> {
    config: &'a RoutingConfig,
    graph: &'a Graph,
    installed: &'a [App],
    /// The microphone that the deck's stands for while that is the default input of the system. The
    /// default microphone of a route is this one.
    inherited: Option<&'a str>,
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
        app_image(find_app(self.installed, app)?)
    }

    /// The installed applications besides these. They are found by their names, whether they run or
    /// not.
    fn others(&self, listed: &[(AppRef, Vec<&Node>)]) -> Vec<(AppRef, Option<Arc<Path>>)> {
        let mut others: Vec<(AppRef, Option<Arc<Path>>)> = Vec::new();
        for app in self.installed {
            let known = AppRef {
                name: app.name.clone(),
                binary: String::new(),
                starter: program_of(app).unwrap_or_default(),
            };
            let listed = listed.iter().map(|(app, _)| app);
            let mut listed = listed.chain(others.iter().map(|(app, _)| app));
            if !listed.any(|app| app.is_same(&known)) {
                // Not those that have to be looked for in a theme: there are hundreds.
                let has_file = matches!(app.icon, Some(deck_palette::Icon::Image(_)));
                others.push((known, has_file.then(|| app_image(app)).flatten()));
            }
        }
        others
    }

    /// The devices that are not the deck's own, after the default one.
    fn devices(&self, direction: Direction) -> Vec<(RouteDevice, String)> {
        let default = self.graph.default_device(direction);
        let inherited = (self.inherited).filter(|_| direction == Direction::Recording);
        let detail = inherited.or_else(|| default.map(Node::label));
        let detail = detail.unwrap_or("None now").to_owned();
        let foreign = self.graph.devices(direction);
        let foreign = foreign.filter(|device| device.owner.is_none());
        std::iter::once((RouteDevice::default(), detail))
            .chain(foreign.map(|device| (RouteDevice::of(device), String::new())))
            .collect()
    }

    fn sources(&self, single_streams: bool) -> Vec<Offer<RouteSource>> {
        const APPS: &str = "Applications that play";
        const OTHERS: &str = "Applications that do not play now";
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
        let playing = apps(self.graph, Direction::Playback, self.installed);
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
        for (app, image) in self.others(&playing) {
            let source = RouteSource::App { app, title: None };
            add(source, "As soon as it plays".into(), OTHERS, image);
        }
        for offer in &mut list {
            offer.choice.only_found = offer.choice.section == OTHERS;
        }
        list
    }

    fn destinations(&self) -> Vec<Offer<RouteDestination>> {
        const MICROPHONES: &str = "A microphone that any application can choose";
        const RECORDING: &str = "Applications that record: hear it as their microphone";
        const OTHERS: &str = "Applications that do not record now";
        const INSTALLED: &str = "Other applications";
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
        let mut listed = apps(self.graph, Direction::Recording, self.installed);
        for (app, _) in &listed {
            add(to(app), None, "", RECORDING, self.image(app));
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
        // The least likely ones last.
        const LATER: &str = "As soon as it records";
        for (app, streams) in apps(self.graph, Direction::Playback, self.installed) {
            if listed.iter().all(|(known, _)| !known.is_same(&app)) {
                add(to(&app), None, LATER, OTHERS, self.image(&app));
                listed.push((app, streams));
            }
        }
        for (app, image) in self.others(&listed) {
            add(to(&app), None, LATER, INSTALLED, image);
        }
        for offer in &mut list {
            offer.choice.only_found = offer.choice.section == INSTALLED;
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
            only_found: false,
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
    let installed = installed(services);
    let inherited = services.routing.system_microphone().inherited;
    let catalog = Catalog {
        config: &config,
        graph: &graph,
        installed: &installed,
        inherited: inherited.as_ref().map(|real| real.label.as_str()),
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
    // One that is not there cannot howl, and there are hundreds of them. The one that is chosen is
    // checked anyway.
    if let Some(destination) = &draft.destination {
        for offer in offers
            .sources
            .iter_mut()
            .filter(|offer| !offer.choice.only_found)
        {
            offer.problem = problem_of(&offer.end, destination);
        }
    }
    if let Some(source) = &draft.source {
        let destinations = offers.destinations.iter_mut();
        for offer in destinations.filter(|offer| !offer.choice.only_found) {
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

/// Whether this is what the user says.
pub fn is_voice(source: &RouteSource) -> bool {
    matches!(
        source,
        RouteSource::Input { .. }
            | RouteSource::Deck {
                sound: DeckSound::Microphone
            }
    )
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
    /// For a destination that is an application: whether it goes on hearing its microphone. `None`
    /// until the user says.
    pub keep_microphone: Option<bool>,
    /// For a source that is an application.
    pub keep_audible: bool,
}

impl Draft {
    /// A new route, or the change of one.
    pub fn new(of: Option<AudioRoute>) -> Self {
        let source = of.as_ref().map(|route| route.source.clone());
        let destination = of.as_ref().map(|route| route.destination.clone());
        Self {
            keep_microphone: match destination {
                Some(RouteDestination::App {
                    keep_microphone, ..
                }) => Some(keep_microphone),
                _ => None,
            },
            keep_audible: of.as_ref().is_none_or(|route| route.keep_audible),
            of,
            source,
            destination,
        }
    }

    /// Whether an application goes on hearing its microphone. Unless the user says otherwise it does,
    /// or the others in a call would not hear them any more. A source that is their voice comes in
    /// place of it, as they would be heard twice.
    pub fn keeps_microphone(&self) -> bool {
        (self.keep_microphone).unwrap_or(!self.source.as_ref().is_some_and(is_voice))
    }

    /// The route from here to there, with everything else as it is.
    fn route(&self, source: RouteSource, mut destination: RouteDestination) -> AudioRoute {
        if let RouteDestination::App {
            keep_microphone, ..
        } = &mut destination
        {
            let draft = Self {
                source: Some(source.clone()),
                ..self.clone()
            };
            *keep_microphone = draft.keeps_microphone();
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

    /// The application that the sound comes from.
    pub fn source_app(&self) -> Option<&AppRef> {
        match &self.source {
            Some(RouteSource::App { app, .. }) => Some(app),
            _ => None,
        }
    }

    /// The application that hears it.
    pub fn destination_app(&self) -> Option<&AppRef> {
        match &self.destination {
            Some(RouteDestination::App { app, .. }) => Some(app),
            _ => None,
        }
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
            ..AppRef::default()
        };
        let firefox = installed(
            "Firefox",
            "org.mozilla.firefox.desktop",
            "/usr/lib/firefox/run",
        );
        let discord = installed("Discord Chat", "a.desktop", "/usr/bin/Discord");
        let chromium = installed("Chromium", "chromium.desktop", "/usr/bin/chromium");
        let all = [chromium, firefox, discord];
        let find = |name: &str, binary: &str| {
            let found = find_app(&all, &app(name, binary));
            found.map(|app| app.name.as_str())
        };
        assert_eq!(find("Firefox", ""), Some("Firefox"));
        assert_eq!(find("AudioIPC Server", "firefox"), Some("Firefox"));
        // What Discord calls its streams, one of which is the name of another program.
        assert_eq!(find("WEBRTC VoiceEngine", "Discord"), Some("Discord Chat"));
        assert_eq!(find("Chromium", "Discord"), Some("Discord Chat"));
        assert_eq!(find("Chromium", "chromium"), Some("Chromium"));
        assert_eq!(find("Chromium", "vesktop"), None);
        assert_eq!(find("Spotify", "spotify"), None);
        assert_eq!(find("", ""), None);

        let name = |of: &str, binary: &str| named(app(of, binary), &all).name;
        assert_eq!(name("WEBRTC VoiceEngine", "Discord"), "Discord Chat");
        assert_eq!(name("Chromium", "vesktop"), "vesktop");
        assert_eq!(name("OBS Studio", "obs"), "OBS Studio");
        // The name is all that tells it from other programs of the same host.
        assert_eq!(name("firefox", "wine64-preloader"), "firefox");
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
            ..AppRef::default()
        };
        draft.keep_microphone = Some(true);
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

    #[test]
    fn a_new_route_leaves_the_user_their_voice() {
        let call = RouteDestination::App {
            app: AppRef {
                name: "Discord".into(),
                binary: String::new(),
                ..AppRef::default()
            },
            keep_microphone: false,
        };
        let mut draft = Draft::new(None);
        draft.destination = Some(call);
        let sound = |sound| Some(RouteSource::Deck { sound });
        draft.source = sound(DeckSound::Soundboard);
        assert!(draft.keeps_microphone());
        let route = draft.finished().unwrap();
        // It is not heard twice.
        draft.source = sound(DeckSound::Microphone);
        assert!(!draft.keeps_microphone());
        draft.keep_microphone = Some(false);
        draft.source = sound(DeckSound::Soundboard);
        assert!(!draft.keeps_microphone());
        // A route that is changed stays as it is.
        assert!(Draft::new(Some(route)).keeps_microphone());
    }
}
