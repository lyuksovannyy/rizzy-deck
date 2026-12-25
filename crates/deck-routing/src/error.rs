use deck_core::platform::PlatformError;

/// Why a routing operation failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum RoutingError {
    /// This system cannot do it; the hint says what to install or change.
    #[error(transparent)]
    Unsupported(#[from] PlatformError),
    /// The user has not allowed it. It may work as soon as they do.
    #[error("Rizzy Deck may not {what}: {hint}")]
    Permission {
        /// What is not allowed, such as "record what other applications play".
        what: String,
        /// Where to allow it, as a sentence without its period.
        hint: String,
    },
    /// The audio server cannot be reached.
    #[error("the audio server is not reachable: {0}")]
    Unavailable(String),
    /// A helper program failed.
    #[error("`{command}` failed: {message}")]
    Command {
        /// The command line.
        command: String,
        /// What it said.
        message: String,
    },
    /// An operating system call failed.
    #[error("{call} failed: {message}")]
    Os {
        /// The function that failed.
        call: &'static str,
        /// The system's message or status code.
        message: String,
    },
    /// The audio server sent something that could not be understood.
    #[error("unexpected data from the audio server: {0}")]
    Parse(String),
    /// A node, port or device is not (or no longer) there.
    #[error("{0} is not available")]
    NotFound(String),
    /// A device of this name exists and does not belong to this instance.
    #[error("the audio device {name:?} already exists and belongs to {owner}")]
    NameTaken {
        /// Node name of the device.
        name: String,
        /// Who has it.
        owner: String,
    },
    /// The request was accepted, but the graph did not change accordingly in time.
    #[error("{0}")]
    NotApplied(String),
    /// The sound would come back to where it is taken from.
    #[error("{0}")]
    Feedback(String),
    /// The request makes no sense, such as linking two inputs.
    #[error("{0}")]
    Invalid(String),
}

impl RoutingError {
    pub(crate) fn unsupported(feature: impl Into<String>, hint: impl Into<String>) -> Self {
        Self::Unsupported(PlatformError::unsupported(feature, hint))
    }
}

/// The result of a routing operation.
pub type Result<T> = std::result::Result<T, RoutingError>;
