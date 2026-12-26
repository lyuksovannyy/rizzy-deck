//! Entries in one file, for another computer or a backup.
//!
//! It is JSON: `{"format": "rizzy-deck-clipboard", "version": 1, "entries": [...]}`. Text is written
//! as text and everything else in base64.

use crate::content::Content;
use crate::error::{ClipboardError, Result};
use crate::history::Entry;
use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use deck_core::fs::{FsError, load_json, save_json};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Arc;

const FORMAT: &str = "rizzy-deck-clipboard";
const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct Archive {
    format: String,
    version: u32,
    #[serde(default)]
    entries: Vec<SavedItem>,
}

#[derive(Serialize, Deserialize)]
struct SavedItem {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    note: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    app: Option<String>,
    #[serde(default)]
    copied: u64,
    formats: Vec<SavedFormat>,
}

#[derive(Serialize, Deserialize)]
struct SavedFormat {
    mime: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base64: Option<String>,
}

/// An entry of a file.
pub(crate) struct Item {
    pub content: Content,
    pub note: String,
    pub app: Option<String>,
    pub copied: u64,
}

pub(crate) fn write(file: &Path, entries: &[(Arc<Entry>, Content)]) -> Result<()> {
    let entries = entries.iter().map(|(entry, content)| SavedItem {
        note: entry.note.clone(),
        app: entry.app.clone(),
        copied: entry.copied,
        formats: (content.formats().iter())
            .map(|format| {
                let text = std::str::from_utf8(&format.data).ok().map(str::to_owned);
                let base64 = text.is_none().then(|| BASE64_STANDARD.encode(&format.data));
                SavedFormat {
                    mime: format.mime.clone(),
                    text,
                    base64,
                }
            })
            .collect(),
    });
    let archive = Archive {
        format: FORMAT.to_owned(),
        version: VERSION,
        entries: entries.collect(),
    };
    Ok(save_json(file, &archive)?)
}

pub(crate) fn read(file: &Path) -> Result<Vec<Item>> {
    let foreign =
        || ClipboardError::Import("this file is not an export of the clipboard history".into());
    let archive: Archive = match load_json(file) {
        Ok(archive) => archive,
        // What the parser says may quote the file.
        Err(FsError::ParseJson { .. }) => return Err(foreign()),
        Err(error) => return Err(error.into()),
    };
    if archive.format != FORMAT {
        return Err(foreign());
    }
    if archive.version > VERSION {
        return Err(ClipboardError::Import(
            "this file was exported by a newer version".into(),
        ));
    }
    let entries = archive.entries.into_iter().map(|entry| {
        let mut content = Content::new();
        for SavedFormat { mime, text, base64 } in entry.formats {
            let data = match (text, base64) {
                (Some(text), _) => text.into_bytes(),
                (None, Some(data)) => BASE64_STANDARD.decode(data).map_err(|_| {
                    ClipboardError::Import(
                        "the file is damaged: it has data that is not base64".into(),
                    )
                })?,
                (None, None) => continue,
            };
            content.set(mime, data);
        }
        Ok(Item {
            content,
            note: entry.note,
            app: entry.app,
            copied: entry.copied,
        })
    });
    entries.collect()
}
