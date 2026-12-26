//! What a name in the list of formats stands for: not every one is content.
//!
//! Next to the content, applications, clipboard managers and compositors put notes to each other on
//! the clipboard, in the same list. A note is about the one offer that it is part of. Kept in the
//! history, or offered again with content that is put back, it would be false, and it may do harm:
//! KWin silently drops an offer that has [`Role::Reoffer`] while there is a selection.
//!
//! This is the one place that knows those names. [`Role::Content`] is everything else, among it
//! names that look like notes and are not:
//!
//! - `application/x-kde-cutselection` ("1" for cut, "0" for copied files; KIO,
//!   `src/widgets/paste.cpp`) says what pasting does with the files next to it. A clipboard that is
//!   put back keeps it. The history does not store it: an old entry must not move files again.
//! - `application/x-kde-suggestedfilename` (KIO, `paste.cpp`) is the name for a file made of the
//!   content. Klipper keeps it as well (`klipper/updateclipboardjob.cpp`).
//! - `application/x-kde4-urilist` (KCoreAddons, `kurlmimedata.cpp`) are the files themselves.

use crate::content::KDE_SECRET;

/// In front of the number of the process in a type that marks what this application put there.
/// Nobody asks for its data, which is empty.
pub(crate) const OURS: &str = "application/x-rizzy-deck-clipboard-";

/// What a format is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// It is what was copied.
    Content,
    /// A question to the owner of an X11 selection, or a fact about that owner.
    Bookkeeping,
    /// A note to clipboard managers or compositors about this one offer.
    Hint,
    /// A note that a program put this there by itself: a clipboard manager what was on a clipboard
    /// before, or this application a text that it is about to paste. Nobody copied anything.
    Reoffer,
    /// The content is a secret, which a history keeps only as [`Passwords`](crate::Passwords) says. An
    /// offer has this only while its content is to stay one; see [`Backend::set`](crate::backend::Backend::set).
    Secret,
}

impl Role {
    /// What the format of this name is for.
    pub fn of(name: &str) -> Self {
        match name {
            // ICCCM 2.6.2 and 2.6.3: targets that every owner answers, and ones that ask it to do
            // something. SAVE_TARGETS is from the clipboard manager specification of freedesktop.org.
            "TARGETS" | "MULTIPLE" | "TIMESTAMP" | "SAVE_TARGETS" | "DELETE"
            | "INSERT_SELECTION" | "INSERT_PROPERTY" => Self::Bookkeeping,
            // ICCCM 2.6.2: about the owner and its window. Emacs and Motif programs have them.
            "CLASS" | "CLIENT_WINDOW" | "HOST_NAME" | "NAME" | "OWNER_OS" | "PROCESS" | "TASK"
            | "USER" | "LENGTH" | "LIST_LENGTH" | "CHARACTER_POSITION" | "COLUMN_NUMBER"
            | "LINE_NUMBER" => Self::Bookkeeping,
            // Klipper offers its newest entry with this when the clipboard became empty
            // (plasma-workspace, `HistoryModel::slotReceivedEmptyClipboard`). KWin cancels such an
            // offer if there is a selection, or if the program that owned the last one still runs
            // (kwin, `SeatInterfacePrivate::registerDataControlDevice` in `src/wayland/seat.cpp`).
            "application/x-kde-onlyReplaceEmpty" => Self::Reoffer,
            // Klipper copied one of the two selections to the other, because the user wants them
            // the same. It skips these itself (`SystemClipboard::checkClipData`).
            "application/x-kde-syncselection" => Self::Reoffer,
            // `deck-input` pastes the text of a macro through the clipboard, over a connection of its
            // own, and puts the old content back at once.
            "application/x-rizzy-deck-passing" => Self::Reoffer,
            // Klipper is to keep this image although it keeps no images
            // (`HistoryModel::checkClipData`). It has done so by the time something is put back.
            "x-kde-force-image-copy" => Self::Hint,
            // The D-Bus name of the program that copied, by which it knows its own files again
            // (kcoreaddons, `KUrlMimeData::setSourceId`). Put back, they come from another one.
            "application/x-kde-source-id" => Self::Hint,
            KDE_SECRET => Self::Secret,
            _ if name.starts_with(OURS) => Self::Hint,
            _ => Self::Content,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_are_told_from_content() {
        for (name, role) in [
            ("text/plain", Role::Content),
            ("UTF8_STRING", Role::Content),
            ("application/x-kde-cutselection", Role::Content),
            ("application/x-kde-suggestedfilename", Role::Content),
            ("x-special/gnome-copied-files", Role::Content),
            ("SAVE_TARGETS", Role::Bookkeeping),
            ("application/x-kde-onlyReplaceEmpty", Role::Reoffer),
            ("application/x-kde-syncselection", Role::Reoffer),
            ("x-kde-passwordManagerHint", Role::Secret),
            ("application/x-rizzy-deck-passing", Role::Reoffer),
            ("application/x-rizzy-deck-clipboard-7-1", Role::Hint),
        ] {
            assert_eq!(Role::of(name), role, "{name}");
        }
    }
}
