//! Saved conversations: one JSON file each, in `conversations` in the data directory.

use crate::types::one_line;
use crate::{ChatRequest, Message, Role, Usage};
use deck_core::{
    fs::{FsError, load_json, save_json},
    paths::Paths,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const TITLE_LENGTH: usize = 60;

/// Identifies a conversation, and names its file.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ConversationId(String);

impl ConversationId {
    /// A new id. Ids sort by creation time.
    pub fn generate() -> Self {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let count = COUNTER.fetch_add(1, Ordering::Relaxed);
        // The process id keeps two running copies of the deck apart.
        let process = std::process::id();
        Self(format!("{:013x}-{process:x}-{count:x}", now_ms()))
    }

    /// Parse an id. Only letters, digits and dashes are allowed, so that an id can never lead out of
    /// the directory.
    pub fn parse(id: &str) -> Option<Self> {
        let valid = (1..=64).contains(&id.len())
            && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        valid.then(|| Self(id.to_owned()))
    }

    /// The id as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for ConversationId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for ConversationId {
    type Error = String;

    fn try_from(id: String) -> Result<Self, String> {
        Self::parse(&id).ok_or_else(|| format!("{id:?} is not a conversation id"))
    }
}

impl From<ConversationId> for String {
    fn from(id: ConversationId) -> Self {
        id.0
    }
}

/// A message of a saved conversation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Turn {
    /// The message.
    #[serde(flatten)]
    pub message: Message,
    /// The reasoning behind an answer. It is shown but never sent back.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub thinking: String,
    /// The model that answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// What the answer took.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    /// When it was added, in milliseconds since 1970.
    #[serde(default)]
    pub at_ms: u64,
}

impl Turn {
    /// A turn added now.
    pub fn new(message: Message) -> Self {
        Self {
            message,
            thinking: String::new(),
            model: None,
            usage: None,
            at_ms: now_ms(),
        }
    }
}

/// A conversation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Conversation {
    /// Its id.
    pub id: ConversationId,
    /// Its title. Taken from the first question until the user picks one.
    #[serde(default)]
    pub title: String,
    /// When it began, in milliseconds since 1970.
    #[serde(default)]
    pub created_ms: u64,
    /// When it last changed.
    #[serde(default)]
    pub updated_ms: u64,
    /// The provider that answers. `None` follows the settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// The model that answers. `None` follows the settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Instructions for this conversation. `None` follows the settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system: Option<String>,
    /// The messages, oldest first.
    #[serde(default)]
    pub turns: Vec<Turn>,
}

impl Default for Conversation {
    fn default() -> Self {
        Self::new()
    }
}

impl Conversation {
    /// An empty conversation with a new id. It exists on disk once it is saved.
    pub fn new() -> Self {
        let now = now_ms();
        Self {
            id: ConversationId::generate(),
            title: String::new(),
            created_ms: now,
            updated_ms: now,
            provider: None,
            model: None,
            system: None,
            turns: Vec::new(),
        }
    }

    /// Add a turn. The first question becomes the title if there is none.
    pub fn push(&mut self, turn: Turn) {
        if self.title.is_empty() && turn.message.role == Role::User {
            self.title = one_line(&turn.message.content, TITLE_LENGTH);
        }
        self.updated_ms = now_ms();
        self.turns.push(turn);
    }

    /// Add a question.
    pub fn push_user(&mut self, text: impl Into<String>) {
        self.push(Turn::new(Message::user(text)));
    }

    /// Change the title. A blank one goes back to the first question.
    pub fn rename(&mut self, title: &str) {
        self.title = one_line(title, 200);
        if self.title.is_empty() {
            let first = self
                .turns
                .iter()
                .find(|turn| turn.message.role == Role::User);
            self.title = first
                .map(|turn| one_line(&turn.message.content, TITLE_LENGTH))
                .unwrap_or_default();
        }
        self.updated_ms = now_ms();
    }

    /// The request for the next answer.
    ///
    /// Empty answers, which a cancelled request leaves behind, are skipped.
    pub fn request(&self) -> ChatRequest {
        let messages = self
            .turns
            .iter()
            .map(|turn| turn.message.clone())
            .filter(|message| !message.content.trim().is_empty())
            .collect();
        ChatRequest {
            messages,
            system: self.system.clone(),
            model: self.model.clone(),
            ..ChatRequest::default()
        }
    }
}

/// A line in the list of conversations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversationSummary {
    /// The id to load it with.
    pub id: ConversationId,
    /// The title.
    pub title: String,
    /// When it began, in milliseconds since 1970.
    pub created_ms: u64,
    /// When it last changed.
    pub updated_ms: u64,
    /// The number of messages.
    pub messages: usize,
}

/// A conversation could not be loaded or saved.
#[derive(Debug, thiserror::Error)]
pub enum ConversationError {
    /// There is no conversation with this id.
    #[error("the conversation {0} does not exist")]
    NotFound(ConversationId),
    /// A file could not be read or written.
    #[error(transparent)]
    File(#[from] FsError),
    /// The directory or a file in it could not be changed.
    #[error("cannot access {}: {source}", path.display())]
    Directory {
        /// The directory or file.
        path: PathBuf,
        /// What went wrong.
        source: std::io::Error,
    },
}

/// The saved conversations. Every method reads or writes files, so call them from a worker thread if
/// there may be many.
#[derive(Debug, Clone)]
pub struct ConversationStore {
    dir: PathBuf,
}

impl ConversationStore {
    /// The store in the data directory.
    pub fn new(paths: &Paths) -> Self {
        Self {
            dir: paths.data_dir.join("conversations"),
        }
    }

    fn file(&self, id: &ConversationId) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    /// Save a conversation, replacing the version before.
    pub fn save(&self, conversation: &Conversation) -> Result<(), ConversationError> {
        std::fs::create_dir_all(&self.dir).map_err(|source| ConversationError::Directory {
            path: self.dir.clone(),
            source,
        })?;
        // New files are readable by their owner only.
        save_json(self.file(&conversation.id), conversation)?;
        Ok(())
    }

    /// Load a conversation.
    pub fn load(&self, id: &ConversationId) -> Result<Conversation, ConversationError> {
        match load_json::<Conversation>(self.file(id)) {
            // The name of the file counts, in case somebody copied one.
            Ok(conversation) => Ok(Conversation {
                id: id.clone(),
                ..conversation
            }),
            Err(error) if error.is_not_found() => Err(ConversationError::NotFound(id.clone())),
            Err(error) => Err(error.into()),
        }
    }

    /// Delete a conversation. Returns whether it existed.
    pub fn delete(&self, id: &ConversationId) -> Result<bool, ConversationError> {
        let path = self.file(id);
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(source) => Err(ConversationError::Directory { path, source }),
        }
    }

    /// All conversations, the last changed first. Damaged files are left out and logged.
    pub fn list(&self) -> Result<Vec<ConversationSummary>, ConversationError> {
        let entries = match std::fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(source) => {
                return Err(ConversationError::Directory {
                    path: self.dir.clone(),
                    source,
                });
            }
        };
        let mut list: Vec<_> = entries
            .flatten()
            .filter_map(|entry| id_of(&entry.path()))
            .filter_map(|id| match self.load(&id) {
                Ok(conversation) => Some(ConversationSummary {
                    messages: conversation.turns.len(),
                    title: conversation.title,
                    created_ms: conversation.created_ms,
                    updated_ms: conversation.updated_ms,
                    id,
                }),
                Err(error) => {
                    log::warn!("leaving out a conversation: {error}");
                    None
                }
            })
            .collect();
        list.sort_by(|a, b| (b.updated_ms, &b.id).cmp(&(a.updated_ms, &a.id)));
        Ok(list)
    }
}

fn id_of(path: &Path) -> Option<ConversationId> {
    if path.extension()? != "json" {
        return None;
    }
    ConversationId::parse(path.file_stem()?.to_str()?)
}

fn now_ms() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |now| u64::try_from(now.as_millis()).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_list_load_delete() {
        let dir = tempfile::tempdir().unwrap();
        let store = ConversationStore::new(&Paths::with_root(dir.path()));
        assert_eq!(store.list().unwrap(), []);

        let mut first = Conversation::new();
        first.push_user("What is\nthe answer?");
        first.push(Turn {
            thinking: "hm".into(),
            model: Some("m".into()),
            usage: Some(Usage::default()),
            ..Turn::new(Message::assistant("42"))
        });
        let mut second = Conversation::new();
        second.push_user("later");
        second.updated_ms = first.updated_ms + 1;
        store.save(&first).unwrap();
        store.save(&second).unwrap();
        std::fs::write(store.dir.join("broken.json"), "{").unwrap();
        std::fs::write(store.dir.join("notes.txt"), "").unwrap();

        let list = store.list().unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, second.id);
        assert_eq!(
            (list[1].title.as_str(), list[1].messages),
            ("What is the answer?", 2)
        );
        assert_eq!(store.load(&first.id).unwrap(), first);
        assert!(store.delete(&first.id).unwrap());
        assert!(!store.delete(&first.id).unwrap());
        assert!(matches!(
            store.load(&first.id),
            Err(ConversationError::NotFound(_))
        ));
    }

    #[test]
    fn titles() {
        let mut conversation = Conversation::new();
        conversation.push_user("a ".repeat(100));
        assert!(conversation.title.chars().count() <= TITLE_LENGTH);
        conversation.rename(" Mine ");
        conversation.push_user("more");
        assert_eq!(conversation.title, "Mine");
        conversation.rename("");
        assert!(conversation.title.starts_with("a a"));
    }

    #[test]
    fn requests_skip_empty_answers() {
        let mut conversation = Conversation::new();
        conversation.push_user("one");
        conversation.push(Turn::new(Message::assistant("")));
        conversation.push_user("two");
        let request = conversation.request();
        assert_eq!(
            request.messages,
            [Message::user("one"), Message::user("two")]
        );
        assert!(request.validate().is_ok());
    }

    #[test]
    fn ids_cannot_leave_the_directory() {
        for bad in ["", "..", "a/b", "a\\b", "a.b", "C:"] {
            assert!(ConversationId::parse(bad).is_none(), "{bad}");
        }
        let (a, b) = (ConversationId::generate(), ConversationId::generate());
        assert_ne!(a, b);
        assert_eq!(ConversationId::parse(a.as_str()), Some(a));
    }
}
