//! How every service is doing, the ones that work included: for the Diagnostics page, and for the
//! welcome.

use super::scan::names_of;
use super::state::{ServiceError, ServiceId};
use super::{MediaError, Services, Severity, sentence};
use deck_ai::Readiness;
use deck_radial::RadialSettings;
use deck_sunbird::Status;
use deck_vision::language::Tag;
use deck_vision::ocr::{EngineStatus, LanguageState, OcrError};

/// How a service is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Condition {
    /// It runs, and nothing is missing.
    Working,
    /// It runs, but a part of it does not work. [`super::Diagnostics`] has the reason.
    Limited,
    /// It is on its way.
    Starting,
    /// It is switched off, by the user or by not being used yet.
    Off,
    /// Something is missing that the user can add.
    NeedsSetup,
}

impl Condition {
    /// What it is called in front of the user.
    pub const fn title(self) -> &'static str {
        match self {
            Self::Working => "Working",
            Self::Limited => "Working in part",
            Self::Starting => "Starting",
            Self::Off => "Off",
            Self::NeedsSetup => "Needs setup",
        }
    }
}

/// The state of one service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceReport {
    /// Which one.
    pub service: ServiceId,
    /// How it is doing.
    pub condition: Condition,
    /// What works, or what is missing, as a sentence.
    pub detail: String,
}

/// Whether a service runs with everything it needs, and a sentence about it.
type State = Result<(Condition, String), ServiceError>;

fn working(detail: impl Into<String>) -> State {
    Ok((Condition::Working, detail.into()))
}

fn needs(detail: &str) -> State {
    Ok((Condition::NeedsSetup, sentence(detail)))
}

/// What can be read of the languages that the user has chosen.
fn scan_state(engine: Result<EngineStatus, OcrError>, languages: &[Tag]) -> State {
    let engine = match engine {
        Ok(engine) => engine,
        Err(error) => return needs(&error.to_string()),
    };
    let name = engine.engine_names();
    if languages.is_empty() && engine.finds_languages {
        return working(format!("Codes and text are read. Text through {name}."));
    }
    if languages.is_empty() {
        return needs("codes can be read. For text, choose the languages to read on the page Scan");
    }
    let (ready, missing): (Vec<_>, Vec<_>) = (languages.iter().cloned())
        .partition(|language| engine.state(language) == LanguageState::Ready);
    if ready.is_empty() {
        let missing = names_of(&missing);
        return needs(&format!("the data to read {missing} is not installed"));
    }
    let read = format!(
        "Codes, and text in {}, are read. Text through {name}.",
        names_of(&ready)
    );
    Ok(match missing.is_empty() {
        true => (Condition::Working, read),
        false => {
            let missing = names_of(&missing);
            let detail = format!("{read} The data to read {missing} is not installed.");
            (Condition::Limited, detail)
        }
    })
}

impl Services {
    /// How every service is doing, in the order of [`ServiceId::ALL`], without those that are not
    /// offered. It asks the system, so do not call it on the main thread.
    pub fn overview(&self) -> Vec<ServiceReport> {
        let is_offered = |service: &&ServiceId| {
            **service != ServiceId::Discord || self.media.discord().is_offered()
        };
        (ServiceId::ALL.iter())
            .filter(is_offered)
            .map(|service| self.report(*service))
            .collect()
    }

    /// How one service is doing; see [`Self::overview`].
    pub fn report(&self, service: ServiceId) -> ServiceReport {
        let worst = (self.diagnostics.of(service).into_iter())
            .filter(|found| found.severity >= Severity::Warning)
            .max_by_key(|found| found.severity);
        let (condition, detail) = match (self.state(service), worst) {
            (Err(ServiceError::Starting(_)), _) => {
                (Condition::Starting, "It is still starting.".to_owned())
            }
            // The diagnostics have the reason of a failure as well, and of one that is over.
            (Err(ServiceError::Unavailable { problem, .. }), _) => (Condition::NeedsSetup, problem),
            (Err(ServiceError::Off(_) | ServiceError::Stopped(_)), Some(found))
            | (Ok((Condition::Off | Condition::NeedsSetup, _)), Some(found)) => {
                (Condition::NeedsSetup, found.problem)
            }
            (Err(ServiceError::Off(_) | ServiceError::Stopped(_)), None) => {
                (Condition::Off, "It is switched off.".to_owned())
            }
            // An error is about the whole service, a warning about a part.
            (Ok(_), Some(found)) if found.severity == Severity::Error => {
                (Condition::NeedsSetup, found.problem)
            }
            (Ok(_), Some(found)) => (Condition::Limited, found.problem),
            (Ok(state), None) => state,
        };
        ServiceReport {
            service,
            condition,
            detail,
        }
    }

    fn state(&self, service: ServiceId) -> State {
        match service {
            ServiceId::Settings => working(match self.settings.path() {
                Some(path) => format!("Changes are saved to {}.", path.display()),
                None => "Changes are not saved in this run.".to_owned(),
            }),
            ServiceId::Shortcuts => {
                let status = self.shortcuts.system_status()?;
                match status.backends.iter().find(|backend| backend.available) {
                    Some(backend) => working(format!(
                        "Shortcuts work from any app through: {}.",
                        backend.backend
                    )),
                    None => match status.backends.first() {
                        Some(backend) => needs(&backend.message),
                        None => needs("this system has no way to register shortcuts"),
                    },
                }
            }
            ServiceId::Audio => {
                self.audio.mixer()?;
                working("Channels, effects and meters run.")
            }
            ServiceId::Routing => {
                self.routing.status()?;
                match self.routing.devices().len() {
                    0 => working("Apps can be moved between devices."),
                    1 => working("Apps can be moved between devices. 1 virtual device exists."),
                    count => working(format!(
                        "Apps can be moved between devices. {count} virtual devices exist."
                    )),
                }
            }
            ServiceId::Soundboard => {
                self.soundboard.pad()?;
                working("Sounds can be played.")
            }
            ServiceId::Capture => {
                self.media.capture_status()?;
                working("Screens, windows and cameras can be recorded.")
            }
            ServiceId::Discord => match self.media.discord().status()? {
                Status::Connected { plugin, .. } => {
                    working(format!("Connected to the Sunbird plugin {plugin}."))
                }
                Status::Incompatible { message } => needs(&message),
                Status::Searching { .. } => needs(
                    "the Sunbird plugin in Discord is not connected. Discord has to run with \
                     the plugin installed",
                ),
            },
            ServiceId::VirtualCamera => {
                if self.camera.is_on() {
                    return working("The camera is on.");
                }
                let ways = self.camera.backends();
                if let Some(way) = ways.iter().find(|way| way.availability.is_available()) {
                    return working(format!(
                        "Ready to be turned on, through: {}.",
                        way.kind.title()
                    ));
                }
                // Says why it did not start, if it was tried.
                if let Err(error @ ServiceError::Unavailable { .. }) = self.camera.status() {
                    return Err(error);
                }
                match ways.into_iter().next().map(|way| way.availability) {
                    Some(deck_vcam::Availability::Unavailable { reason, .. }) => needs(&reason),
                    _ => Err(ServiceError::Off(service)),
                }
            }
            ServiceId::Recorder => {
                self.recorder.handle()?;
                working("Scenes can be recorded.")
            }
            ServiceId::Input => {
                self.input.status()?;
                working("Macros can press keys and move the pointer.")
            }
            ServiceId::Windows => {
                self.input.focused_window()?;
                working("Macros can tell which app is in front.")
            }
            ServiceId::Macros => {
                self.macros.engine()?;
                working(if self.shortcuts.can_capture() {
                    "Macros can be recorded and run."
                } else {
                    "Macros can be run, but not recorded. The Shortcuts page says why."
                })
            }
            ServiceId::Clipboard => {
                let engine = self.clipboard.engine()?;
                self.clipboard.backend()?;
                working(match engine.status().paused {
                    Some(_) => "Recording is paused.",
                    None => "What you copy is kept.",
                })
            }
            ServiceId::Typing => match self.typing.status() {
                deck_typing::Status::Off => Err(ServiceError::Off(service)),
                deck_typing::Status::Reading => {
                    working("The shortcut fixes the last words that you typed.")
                }
                deck_typing::Status::Paused(pause) => working(format!("{}.", pause.text())),
                deck_typing::Status::NeedsSetup(missing) => {
                    let missing = missing.first();
                    needs(missing.map_or("a step is missing", deck_typing::Setup::heading))
                }
            },
            ServiceId::Radial => {
                let store = self.radial.store()?;
                if !self.settings.get::<RadialSettings>().enabled {
                    return Err(ServiceError::Off(service));
                }
                working(match store.snapshot().menus.len() {
                    0 => "Ready. There is no menu yet.",
                    _ => "Menus open with their shortcuts.",
                })
            }
            ServiceId::Ai => match self.ai.registry()?.default_provider() {
                Ok(provider) => match provider.readiness() {
                    Readiness::NotReady(error) => needs(&error.to_string()),
                    _ => working(format!("Questions go to {}.", provider.name())),
                },
                Err(_) => needs(
                    "no language model is set up. Add an API key, or install a command line \
                     tool such as claude or codex",
                ),
            },
            ServiceId::Emoji => {
                self.emoji.status()?;
                working("Emojis and symbols can be picked.")
            }
            ServiceId::Files => {
                self.recent.status()?;
                match self.recent.is_on() {
                    true => working("The files that you open are listed on the page Media."),
                    false => Err(ServiceError::Off(service)),
                }
            }
            ServiceId::Scan => match self.media.can_take_still() {
                Err(MediaError::Capture(error)) => needs(&error.to_string()),
                // The rest is on the line of the screens.
                _ => scan_state(self.scan.status()?, &self.scan.languages()),
            },
            ServiceId::Songs => {
                self.songs.check()?;
                match self.songs.is_allowed() {
                    true => working("Songs can be recognized, through Shazam."),
                    false => Ok((
                        Condition::Off,
                        "Nothing is recorded or sent before you allow it.".to_owned(),
                    )),
                }
            }
            ServiceId::Extensions => {
                self.extensions.host()?;
                working("Extensions can be installed and run.")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::Diagnostic;
    use crate::services::headless::Headless;

    #[test]
    fn radial_menus_say_whether_they_are_on() {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        let services = &app.services;
        // The pretended mouse has nothing to complain about.
        let report = services.report(ServiceId::Radial);
        assert_eq!(report.condition, Condition::Working, "{report:?}");
        (services.settings)
            .update::<RadialSettings>(|radial| radial.enabled = false)
            .unwrap();
        assert_eq!(services.report(ServiceId::Radial).condition, Condition::Off);
    }

    #[test]
    fn macros_say_whether_they_can_be_recorded() {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        let detail = || app.services.report(ServiceId::Macros).detail;
        assert_eq!(detail(), "Macros can be recorded and run.");
        app.keys.hide_keyboard();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while app.services.shortcuts.can_capture() {
            assert!(std::time::Instant::now() < deadline, "nobody noticed");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(detail().starts_with("Macros can be run, but not recorded."));
    }

    #[test]
    fn a_service_is_off_working_limited_or_needs_something() {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        let services = &app.services;
        let of = |id| services.report(id).condition;
        assert_eq!(of(ServiceId::Audio), Condition::Working);
        assert_eq!(of(ServiceId::Routing), Condition::Off);
        // No key and no program.
        assert_eq!(of(ServiceId::Ai), Condition::NeedsSetup);

        let missing = Diagnostic::warning(ServiceId::Audio, "device", "the headset is missing");
        services.diagnostics.report(missing);
        let audio = services.report(ServiceId::Audio);
        assert_eq!(audio.condition, Condition::Limited);
        assert_eq!(audio.detail, "The headset is missing.");

        let error = ServiceError::unavailable(ServiceId::Routing, "PipeWire does not run");
        services.diagnostics.report_failure(&error);
        assert_eq!(of(ServiceId::Routing), Condition::NeedsSetup);
        // Nobody hears of Discord.
        let overview = services.overview();
        assert_eq!(overview.len(), ServiceId::ALL.len() - 1);
        assert!(
            overview
                .iter()
                .all(|report| report.service != ServiceId::Discord)
        );
    }
}
