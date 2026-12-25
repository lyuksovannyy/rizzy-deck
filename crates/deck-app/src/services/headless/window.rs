//! Pages in a window that is laid out but not shown.

use super::Headless;
use crate::pages::Page;
use crate::services::Request;
use crate::shell::MainWindow;
use gpui_kit::base::Root;
use gpui_kit::{AnyWindowHandle, Entity, TestAppContext};
use std::time::{Duration, Instant};

/// How long [`settle`] waits.
const PATIENCE: Duration = Duration::from_secs(20);

impl Headless {
    /// Installs the services and everything of the user interface in place of the real
    /// application's, and carries out their requests. Do this once per test, before anything else
    /// with `cx`.
    ///
    /// The shell takes the requests from then on, so do not read [`Self::requests`] any more.
    pub fn install(&self, cx: &mut TestAppContext) {
        // The test executor panics when the main thread has nothing to do but tasks still wait for
        // something, which it takes for a deadlock. Here they wait for the threads of the services.
        cx.executor().allow_parking();
        let (services, requests) = (self.services.clone(), self.requests.clone());
        cx.update(|cx| crate::app::install(services, requests, cx));
    }

    /// Opens the main window at this page, or changes to it, as [`Request::OpenPage`] does.
    /// [`Self::install`] comes first.
    pub fn open_page<P: Page>(&self, cx: &mut TestAppContext) -> (Entity<P>, AnyWindowHandle) {
        self.services.request(Request::OpenPage(P::ID.into()));
        let mut found = None;
        settle(cx, "opening the page", |cx| {
            found = cx.windows().into_iter().find_map(|window| {
                let root = window.downcast::<Root>()?;
                let main = root
                    .read_with(cx, |root, _| root.view().clone())
                    .ok()?
                    .downcast::<MainWindow>()
                    .ok()?;
                let page = main.read_with(cx, |main, _| main.current_view())?;
                Some((page.downcast::<P>().ok()?, window))
            });
            found.is_some()
        });
        found.expect("settle waits for it")
    }
}

/// Lets the main thread work until `done`, for things that threads of the services do.
///
/// [`TestAppContext::run_until_parked`] alone is not enough for them: it returns as soon as the main
/// thread has nothing to do, whether or not a thread is about to give it something. Panics after
/// 20 seconds, saying that `what` did not happen.
#[track_caller]
pub fn settle(
    cx: &mut TestAppContext,
    what: &str,
    mut done: impl FnMut(&mut TestAppContext) -> bool,
) {
    let until = Instant::now() + PATIENCE;
    loop {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        assert!(Instant::now() < until, "{what} did not happen");
        std::thread::sleep(Duration::from_millis(5));
    }
}
