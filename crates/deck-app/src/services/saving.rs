//! Writing the settings to their file shortly after they change, and again until that works.

use super::{Diagnostic, Level, Notice, ServiceId, Services, sentence};
use crate::bridge;
use gpui_kit::{App, AppContext as _, Context, SystemNotification, Task};
use std::time::Duration;

/// How long the settings must rest before they are written, so that dragging a slider writes once.
const SAVE_DELAY: Duration = Duration::from_millis(500);
/// How long to wait after a failure. Every further one doubles it.
const FIRST_RETRY: Duration = Duration::from_secs(5);
/// The longest wait between two tries.
const LAST_RETRY: Duration = Duration::from_secs(60);
/// The key of the diagnostic, and the tag of the notice.
const SAVE: &str = "save";

/// Writes changed settings now. False if that does not work, and then the user has been told.
pub(super) fn save(services: &Services) -> bool {
    let store = &services.settings;
    if !store.is_dirty() {
        return true;
    }
    let diagnostics = &services.diagnostics;
    match store.save() {
        Ok(()) => {
            diagnostics.clear(ServiceId::Settings, SAVE);
            true
        }
        Err(error) => {
            let known = diagnostics.of(ServiceId::Settings);
            let is_news = known.iter().all(|problem| problem.key != SAVE);
            let problem = format!("The settings are not saved: {error}");
            diagnostics.report(
                Diagnostic::warning(ServiceId::Settings, SAVE, problem.as_str()).with_fix(
                    "Your changes work until Rizzy Deck quits. Make room on the disk or allow \
                     writing to that folder; saving is tried again every minute.",
                ),
            );
            // Once, and not again for every try.
            if is_news {
                let title = "The settings are not saved";
                let body = sentence(&error.to_string());
                (services.notify).show(Notice::new(Level::Error, title, body).with_tag(SAVE));
            }
            false
        }
    }
}

/// The next write.
struct Saver {
    services: Services,
    /// Replaced, and so called off, by every change.
    pending: Option<Task<()>>,
}

impl Saver {
    fn save_after(&mut self, delay: Duration, retry: Duration, cx: &mut Context<Self>) {
        self.pending = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let Ok(services) = this.read_with(cx, |this, _| this.services.clone()) else {
                return;
            };
            let saved = cx.background_spawn(async move { save(&services) }).await;
            if !saved {
                // Fails only while quitting.
                let _ = this.update(cx, |this, cx| {
                    this.save_after(retry, (retry * 2).min(LAST_RETRY), cx);
                });
            }
        }));
    }
}

/// Saves the settings from now on: shortly after every change, and at the end.
pub(super) fn follow(services: &Services, cx: &mut App) {
    let changes = services.settings.subscribe();
    let services = services.clone();
    let saver = cx.new(|cx| {
        bridge::deliver(changes, cx, |saver: &mut Saver, _, cx| {
            saver.save_after(SAVE_DELAY, FIRST_RETRY, cx);
        })
        .detach();
        Saver {
            services: services.clone(),
            pending: None,
        }
    });
    cx.on_app_quit(move |cx| {
        // Also keeps the entity alive for as long as the application.
        let _ = &saver;
        if !save(&services) {
            // No window is left for a notice, and no later try.
            cx.show_system_notification(SystemNotification {
                tag: SAVE.into(),
                title: "Your last settings are lost".into(),
                body: "Rizzy Deck quit and could not save them. The log says why.".into(),
                actions: Vec::new(),
            });
        }
        async {}
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::Request;
    use deck_core::paths::Paths;
    use deck_core::settings::{General, SettingsStore};
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn settings_are_saved_once_they_settle(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::with_root(dir.path());
        paths.create_all().unwrap();
        let store = SettingsStore::open(&paths).unwrap();
        let (services, _requests) = Services::new(paths, store.clone());
        cx.update(|cx| services.install(cx));

        store
            .update::<General>(|general| general.close_to_tray = !general.close_to_tray)
            .unwrap();
        cx.run_until_parked();
        assert!(store.is_dirty());
        cx.executor().advance_clock(SAVE_DELAY / 2);
        store
            .update::<General>(|general| general.start_minimized = !general.start_minimized)
            .unwrap();
        cx.run_until_parked();
        cx.executor().advance_clock(SAVE_DELAY * 3 / 4);
        cx.run_until_parked();
        assert!(store.is_dirty(), "a change restarts the delay");
        cx.executor().advance_clock(SAVE_DELAY);
        cx.run_until_parked();
        assert!(!store.is_dirty());
    }

    #[gpui_kit::test]
    fn a_save_that_fails_is_told_and_tried_again(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::with_root(dir.path());
        paths.create_all().unwrap();
        let store = SettingsStore::open(&paths).unwrap();
        let (services, requests) = Services::new(paths.clone(), store.clone());
        cx.update(|cx| services.clone().install(cx));
        // No file can take the place of a folder, whoever runs the test.
        let in_the_way = paths.settings_file();
        std::fs::create_dir(&in_the_way).unwrap();

        store
            .update::<General>(|general| general.start_minimized = true)
            .unwrap();
        let wait = |time, cx: &mut TestAppContext| {
            cx.run_until_parked();
            cx.executor().advance_clock(time);
            cx.run_until_parked();
        };
        wait(SAVE_DELAY, cx);
        let found = services.diagnostics.of(ServiceId::Settings);
        assert_eq!(found.len(), 1);
        assert!(found[0].problem.contains("settings.toml"), "{found:?}");
        wait(FIRST_RETRY, cx);
        assert!(store.is_dirty());
        let notices = (requests.try_iter()).filter(|it| matches!(it, Request::Notify(_)));
        assert_eq!(notices.count(), 1, "told once, not for every try");

        std::fs::remove_dir(&in_the_way).unwrap();
        wait(FIRST_RETRY * 2, cx);
        assert!(!store.is_dirty());
        assert_eq!(services.diagnostics.of(ServiceId::Settings), []);
        let stored = SettingsStore::open(&paths).unwrap();
        assert!(stored.get::<General>().start_minimized);
    }
}
