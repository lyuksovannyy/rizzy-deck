//! The native half of the Rizzy Deck Passthrough plugin, loaded into Discord Phoenix by Sunbird.
//!
//! # What runs
//!
//! - The link of [`deck_sunbird::sender`]: a thread that waits for rizzy-deck in the system.
//! - The tap (Linux on x86-64), a thread that follows the files Discord's media engine dumps
//!   what it decodes into. See `linux/mod.rs` for how it shares that dump with the Discord Call
//!   Recorder. Without a connection it sleeps, too.
//!
//! # Rules for code in here
//!
//! It shares a process with Discord. No panic leaves a function that Discord or Sunbird calls,
//! Discord's threads never wait for rizzy-deck, and nothing is written outside of Sunbird's
//! folder and our own in `/dev/shm`.

mod abi;
mod call;
mod config;
mod engine;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod linux;
mod tap;

use std::{
    ffi::c_void,
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    sync::{Mutex, MutexGuard, PoisonError},
};

use abi::{Api, Reply};
use call::CallState;
use config::Config;
use engine::Engine;
use serde::de::{DeserializeOwned, IgnoredAny};
use serde_json::{Value, json};

struct Plugin {
    api: Api,
    home: PathBuf,
    config: Config,
    call: CallState,
    /// `None` while the plugin is disabled in its settings, or if it could not start.
    engine: Option<Engine>,
    error: Option<String>,
}

static PLUGIN: Mutex<Option<Plugin>> = Mutex::new(None);
/// For log lines. Its own lock, as they also come while the plugin is locked.
static LOG: Mutex<Option<Api>> = Mutex::new(None);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Logger;

impl log::Log for Logger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::Level::Info
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata())
            && let Some(api) = *lock(&LOG)
        {
            api.log(record.level() as u32 - 1, &record.args().to_string());
        }
    }

    fn flush(&self) {}
}

fn set_logger(api: Option<Api>) {
    *lock(&LOG) = api;
    // Fails if it is set already.
    let _ = log::set_logger(&Logger);
    log::set_max_level(log::LevelFilter::Info);
}

impl Plugin {
    fn apply(&mut self, config: Config) {
        let save = config != self.config;
        self.config = config;
        if save && let Err(e) = self.config.save(&self.home) {
            log::warn!("cannot save the settings: {e}");
        }
        match (&self.engine, self.config.enabled) {
            (Some(engine), true) => engine.configure(self.config.clone()),
            (None, true) => {
                let (config, call) = (self.config.clone(), self.call.clone());
                match Engine::start(self.api, &self.home, config, call) {
                    Ok(engine) => (self.engine, self.error) = (Some(engine), None),
                    Err(e) => {
                        log::error!("cannot start: {e}");
                        self.error = Some(format!("cannot start: {e}"));
                    }
                }
            }
            (_, false) => (self.engine, self.error) = (None, None),
        }
    }
}

/// Checks and copies Sunbird's table, and asks for Sunbird's folder.
///
/// # Safety
/// `api` must be null or point to the table.
unsafe fn read_api(api: *const Api) -> Option<(Api, PathBuf)> {
    if api.is_null() {
        return None;
    }
    // SAFETY: as the caller promises; the version is the first field in every version.
    let api = unsafe {
        if api.cast::<u32>().read() != abi::VERSION {
            return None;
        }
        *api
    };
    let home = api.query("home").map(PathBuf::from)?;
    Some((api, home))
}

/// Runs in Discord's process before Discord does.
///
/// # Safety
/// Called by Sunbird with its table, while there is only one thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sunbird_native_early(api: *const Api) -> i32 {
    let result = catch_unwind(|| {
        // SAFETY: as the caller promises.
        let Some((api, home)) = (unsafe { read_api(api) }) else {
            return -1;
        };
        set_logger(Some(api));
        let config = Config::load(&home);
        if config.enabled {
            tap::early(api, &home, &config);
        }
        0
    });
    result.unwrap_or(-2)
}

/// Runs when the plugin is loaded.
///
/// # Safety
/// Called by Sunbird with its table.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sunbird_native_init(api: *const Api) -> i32 {
    let result = catch_unwind(|| {
        // SAFETY: as the caller promises.
        let Some((api, home)) = (unsafe { read_api(api) }) else {
            return -1;
        };
        set_logger(Some(api));
        let config = Config::load(&home);
        let mut guard = lock(&PLUGIN);
        // Ends the previous one first, should there be one.
        drop(guard.take());
        let plugin = guard.insert(Plugin {
            api,
            home,
            config: config.clone(),
            call: CallState::default(),
            engine: None,
            error: None,
        });
        plugin.apply(config);
        0
    });
    result.unwrap_or(-2)
}

/// Runs before the plugin is unloaded. All threads have ended when it returns.
#[unsafe(no_mangle)]
pub extern "C" fn sunbird_native_unload() {
    let _ = catch_unwind(|| {
        let plugin = lock(&PLUGIN).take();
        drop(plugin);
        tap::unloaded();
        set_logger(None);
    });
}

/// Runs a function of the plugin with its JSON argument and sends the JSON result.
///
/// # Safety
/// As for the exported functions below.
unsafe fn answer<T: DeserializeOwned>(
    (arg, len): (*const u8, usize),
    reply: Reply,
    slot: *mut c_void,
    run: impl FnOnce(&mut Plugin, T) -> Value,
) {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let bytes = if arg.is_null() || len == 0 {
            b"null"
        } else {
            // SAFETY: the pointer and length are Sunbird's copy of the argument.
            unsafe { std::slice::from_raw_parts(arg, len) }
        };
        let arg = serde_json::from_slice(bytes).map_err(|e| format!("bad argument: {e}"))?;
        let mut guard = lock(&PLUGIN);
        let plugin = guard.as_mut().ok_or("the plugin is not running")?;
        Ok::<_, String>(run(plugin, arg))
    }));
    let value = match result {
        Ok(Ok(value)) => value,
        Ok(Err(error)) => json!({ "error": error }),
        Err(_) => json!({ "error": "the plugin crashed, see Sunbird's log" }),
    };
    let text = value.to_string();
    // SAFETY: Sunbird's function with its slot, used once and during the call, as it asks for.
    unsafe { reply(slot, text.as_ptr(), text.len()) };
}

fn status(plugin: &Plugin) -> Value {
    let (link, tap) = match &plugin.engine {
        Some(engine) => engine.status(),
        None => Default::default(),
    };
    json!({
        "running": plugin.engine.is_some(),
        "client": link.client,
        "error": plugin.error.as_ref().or(link.error.as_ref()),
        "tap": tap,
    })
}

/// Applies the settings, a [`Config`]. Answers like [`rd_status`].
///
/// # Safety
/// Called by Sunbird: `arg` points to `len` bytes, and `reply` takes `slot`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rd_configure(arg: *const u8, len: usize, reply: Reply, slot: *mut c_void) {
    // SAFETY: passed on as they came.
    unsafe {
        answer((arg, len), reply, slot, |plugin, config: Config| {
            plugin.apply(config);
            status(plugin)
        });
    }
}

/// Takes the current call, a [`CallState`].
///
/// # Safety
/// As for [`rd_configure`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rd_call_state(
    arg: *const u8,
    len: usize,
    reply: Reply,
    slot: *mut c_void,
) {
    // SAFETY: passed on as they came.
    unsafe {
        answer((arg, len), reply, slot, |plugin, call: CallState| {
            if plugin.call != call {
                plugin.call = call;
                if let Some(engine) = &plugin.engine {
                    engine.set_call(plugin.call.clone());
                }
            }
            json!({ "ok": true })
        });
    }
}

/// Answers how it is going: `{running, client, error, tap: {state, message}}`.
///
/// # Safety
/// As for [`rd_configure`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rd_status(arg: *const u8, len: usize, reply: Reply, slot: *mut c_void) {
    // SAFETY: passed on as they came.
    unsafe {
        answer((arg, len), reply, slot, |plugin, _: IgnoredAny| {
            status(plugin)
        });
    }
}
