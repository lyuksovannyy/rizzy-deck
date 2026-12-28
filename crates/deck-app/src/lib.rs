//! The rizzy-deck desktop application.
//!
//! The binary is a thin wrapper around this library, so that the UI tests and the screenshot
//! example drive the same code.
//!
//! # How the parts fit together
//!
//! - [`app`] starts the process: it claims the [single instance](ipc), opens the settings, installs
//!   [`services::Services`] as a GPUI global, applies the [`theme`] and opens the windows.
//! - Everything a user can trigger is a command in the `CommandRegistry` ([`commands`]). Handlers run
//!   on any thread; those that touch the UI send a [`services::Request`], which the main thread
//!   carries out ([`shell`]).
//! - Back ends report through channels. [`bridge`] delivers their messages to an entity on the main
//!   thread without polling.
//! - The [`palette`] talks to one [`palette::PaletteModel`], so the search engine can be swapped.
//! - The [`viewer`] shows pictures in windows of their own, with `deck-media`. A process that was started for a
//!   file runs only that, until something else is wanted ([`shell::run_viewer_alone`]).
//! - Each feature page is one module under [`pages`] and one entry in its registry.
//!
//! # Services
//!
//! Every back end is a field of [`services::Services`], reached with `Services::global(cx)`. The
//! handles are cheap to clone and work from any thread. When a back end does not run, its calls
//! return a [`services::ServiceError`] that says why, and [`services::Diagnostics`] lists it.
//!
//! | Field | Handle | Owns | Used by |
//! |---|---|---|---|
//! | `diagnostics` | [`Diagnostics`](services::Diagnostics) | What is missing, and how to fix it | every page |
//! | `notify` | [`Notifier`](services::Notifier) | Toasts and notifications of the system | every page |
//! | `shortcuts` | [`Shortcuts`](services::Shortcuts) | Global shortcuts, their recording and their state | Shortcuts, Macros, Soundboard, settings |
//! | `routing` | [`Routing`](services::Routing) | Virtual devices, routes of applications, the graph of who plays where, the microphone switch | App Router; Mixer for its outputs and the system microphone |
//! | `audio` | [`Audio`](services::Audio) | The mixer, effect chains, meters, spectra, taps | Mixer, Voice Changer; Soundboard for its channels |
//! | `voice` | [`VoiceChanger`](services::VoiceChanger) | The voice, the channels where it is on, and its effects in the mixer | Voice Changer; Mixer for its effects |
//! | `soundboard` | [`Soundboard`](services::Soundboard) | The sound library and its voices | Soundboard |
//! | `media` | [`Media`](services::Media) | Live pictures and sounds by source id, Discord calls | Recorder |
//! | `recorder` | [`Recorder`](services::Recorder) | Scenes, recording, replay | Recorder |
//! | `camera` | [`VirtualCamera`](services::VirtualCamera) | The virtual camera | Recorder |
//! | `clipboard` | [`Clipboard`](services::Clipboard) | The clipboard history | Clipboard |
//! | `input` | [`Input`](services::Input) | Simulated keys, the focused window, the clipboard | Macros |
//! | `macros` | [`Macros`](services::Macros) | The macro library, its engine and triggers | Macros |
//! | `ai` | [`Ai`](services::Ai) | Providers, conversations, the prompt that waits | AI |
//! | `extensions` | [`Extensions`](services::Extensions) | The extension host | Extensions |
//! | `emoji` | [`Emoji`](services::Emoji) | What was picked in the emoji picker | the emoji picker and its page |
//! | `songs` | [`Songs`](services::Songs) | Recognizing songs | [`songs`], a section of the page Settings |
//! | `scan` | [`Scan`](services::Scan) | Reading text and codes in pictures | [`scan`], the page Scan |
//! | `finder` | [`Finder`](services::Finder) | The palette's search engine and calculator | the palette |
//!
//! [`services`] tells in which order they start and stop. A view follows a service by bridging its
//! `subscribe()` with [`bridge::deliver`], and looks again when
//! [`Services::changes`](services::Services::changes) names it.
//!
//! # Adding a feature
//!
//! Fill in `src/pages/<name>/`. [`pages::Page::install`] runs once at startup, before any window
//! exists and before the services start: register commands there and take the
//! [`ShortcutOwner`](services::Shortcuts::owner) of the feature, but expect every back end to be
//! off still. [`pages::Page::new`] builds the view each time the window opens. State that is only
//! the page's lives in the view, or in a global of its own; back ends are never a page's.
//!
//! The view stays while another page is open. Pictures, meters and spectra are for the eye only, so
//! subscribe to them in [`pages::Page::shown`], and let go of them there.
//!
//! What pages share is in [`ui`], such as [`ui::ShortcutField`], which records a global shortcut and
//! says who else has the keys.
//!
//! Every key that does something in a window by itself is listed in [`builtin_keys`]. Bind or compare
//! it with the entry there: a key gives way while a shortcut of the user has it, and the list is what
//! names it then. [`unused_keys`] sees to it that a key without a use changes nothing on the screen.
//!
//! Test pages with [`services::headless::Headless`], which runs the services over stand-ins for the
//! devices, opens a page in a window that is not shown, and tells what the page did to them.

pub mod app;
pub mod assets;
pub mod bridge;
pub mod builtin_keys;
pub mod cli;
pub mod clipboard;
pub mod commands;
pub mod emoji;
pub mod ipc;
pub mod keys;
pub mod logging;
pub mod pages;
pub mod palette;
pub mod scan;
pub mod services;
pub mod shell;
pub mod songs;
pub mod startup;
pub mod system;
pub mod theme;
pub mod ui;
pub mod unused_keys;
pub mod viewer;
