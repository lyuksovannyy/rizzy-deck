//! Tells the main thread when the screen is locked. Without anybody who tells, the application goes on as ever: the
//! windows above the others just stay open behind the lock screen.

use super::state::ServiceId;
use super::{Request, STOP_LIMIT, Services, spawn};
use crate::system::lock::OpenLock;
use std::sync::Arc;

pub(super) fn follow(services: &Services, open: OpenLock) {
    let (requests, lifecycle) = (services.requests(), services.lifecycle.clone());
    // On a thread of its own, as a desktop that hangs has to keep nobody waiting.
    let spawned = spawn("screen lock start", move || {
        let on_lock = Arc::new(move || {
            // Fails when the application quits.
            let _ = requests.send(Request::ScreenLocked);
        });
        match open(on_lock) {
            Ok(watch) => {
                log::info!("the lock screen is told by {}", watch.source());
                lifecycle.on_stop(ServiceId::Windows, STOP_LIMIT, move || drop(watch));
            }
            Err(error) => log::info!("{error}"),
        }
    });
    if let Err(error) = spawned {
        log::error!("the lock screen is not followed: {error}");
    }
}
