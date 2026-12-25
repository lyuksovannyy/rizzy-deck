//! Reads what Discord receives. Written for Linux on x86-64; elsewhere only the call state and
//! its events are passed through, and the app is told so.

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub use crate::linux::{Tap, early, start, unloaded};

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
pub use none::{Tap, early, start, unloaded};

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
mod none {
    use std::{io, path::Path, sync::Arc};

    use deck_sunbird::protocol::{TapState, TapStatus};

    use crate::{abi::Api, config::Config, engine::Core};

    // The Linux tap finds the functions it hooks by the machine code of that build. The Windows
    // build has another calling convention, compiler and folder for shared memory, so none of it
    // carries over: it has to be worked out from that program, with one at hand to test against.
    #[cfg(windows)]
    const MESSAGE: &str = "Sound and pictures of single people can only be read from Discord \
                           Phoenix on 64-bit Linux PCs so far. For the whole call, add \
                           \u{201C}The whole call\u{201D} to the mixer and that channel to the \
                           recording, and record Discord's window. Who is in the call is still \
                           shown.";
    #[cfg(not(windows))]
    const MESSAGE: &str = "Sound and pictures can only be read from Discord Phoenix on 64-bit \
                           Linux PCs so far. Who is in the call is still shown.";

    pub struct Tap;

    impl Tap {
        pub fn stop(self) {}
    }

    pub fn unloaded() {}

    pub fn early(_: Api, _: &Path, _: &Config) {}

    pub fn start(_: Api, _: &Path, core: Arc<Core>) -> io::Result<Tap> {
        core.set_tap(TapStatus {
            state: TapState::Unsupported,
            message: MESSAGE.into(),
        });
        Ok(Tap)
    }
}
