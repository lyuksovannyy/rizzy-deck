//! What runs while the plugin is enabled: the link to the app and the media tap.

use std::{
    io,
    path::Path,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use deck_sunbird::{
    Endpoint, Waker,
    protocol::TapStatus,
    sender::{LinkStatus, Server, ServerConfig},
};

use crate::{
    abi::Api,
    call::{self, CallState, Received},
    config::Config,
    tap::{self, Tap},
};

struct State {
    config: Config,
    call: CallState,
    received: Received,
    tap: TapStatus,
}

/// Shared between Discord's threads that call in, the link and the tap.
pub struct Core {
    pub server: Server,
    /// Wakes the tap.
    pub waker: Waker,
    state: Mutex<State>,
}

#[cfg_attr(
    not(all(target_os = "linux", target_arch = "x86_64")),
    allow(dead_code)
)]
impl Core {
    pub fn new(endpoint: Endpoint, config: Config, call: CallState) -> io::Result<Arc<Self>> {
        let waker = Waker::new()?;
        let link = ServerConfig {
            endpoint,
            plugin: env!("CARGO_PKG_VERSION").into(),
        };
        let on_change = {
            let waker = waker.clone();
            move || waker.wake()
        };
        let core = Arc::new(Self {
            server: Server::start(link, on_change)?,
            waker,
            state: Mutex::new(State {
                config,
                call,
                received: Received::new(),
                tap: TapStatus::default(),
            }),
        });
        core.change(|_| {});
        Ok(core)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self, change: impl FnOnce(&mut State)) {
        let mut state = self.state();
        change(&mut state);
        let snapshot = call::snapshot(&state.config, &state.call, &state.received, &state.tap);
        // Still under the lock, or an older state could overwrite this one.
        self.server.set_state(snapshot);
    }

    pub fn config(&self) -> Config {
        self.state().config.clone()
    }

    pub fn call(&self) -> CallState {
        self.state().call.clone()
    }

    pub fn tap(&self) -> TapStatus {
        self.state().tap.clone()
    }

    pub fn set_config(&self, config: Config) {
        self.change(|s| s.config = config);
        self.waker.wake();
    }

    pub fn set_call(&self, call: CallState) {
        self.change(|s| s.call = call);
        self.waker.wake();
    }

    /// The tap found out what is received.
    pub fn set_received(&self, received: Received) {
        if self.state().received != received {
            self.change(|s| s.received = received);
        }
    }

    pub fn set_tap(&self, tap: TapStatus) {
        if self.tap() != tap {
            log::info!("media: {:?}. {}", tap.state, tap.message);
            self.change(|s| s.tap = tap);
        }
    }
}

pub struct Engine {
    core: Arc<Core>,
    tap: Option<Tap>,
}

impl Engine {
    pub fn start(api: Api, home: &Path, config: Config, call: CallState) -> io::Result<Self> {
        let core = Core::new(Endpoint::resolve()?, config, call)?;
        let tap = tap::start(api, home, core.clone())?;
        Ok(Self {
            core,
            tap: Some(tap),
        })
    }

    pub fn configure(&self, config: Config) {
        self.core.set_config(config);
    }

    pub fn set_call(&self, call: CallState) {
        self.core.set_call(call);
    }

    pub fn status(&self) -> (LinkStatus, TapStatus) {
        (self.core.server.status(), self.core.tap())
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        if let Some(tap) = self.tap.take() {
            tap.stop();
        }
    }
}
