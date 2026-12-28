//! Copying from the viewer on Linux.
//!
//! There a copy stays with the program that made it: whoever pastes asks that program, so it is gone when the program
//! ends, unless the desktop has a clipboard manager. The viewer may run alone, and then its process ends with its
//! last window. So it is asked here whether something that was copied is [still there](Copying::holds), and the
//! process stays until that is replaced.
//!
//! The toolkit also only offers texts to other programs on Linux, and a picture as an empty text (gpui-fast-linux
//! 0.1.24, `write_to_clipboard`). So pictures go through the clipboard of the history, whether or not that runs.

use super::clipboard::Clipboard;
use super::state::{ServiceError, ServiceId, lock};
use super::{Factory, Services};
use crate::shell;
use deck_clipboard::backend::{Backend, PutId};
use deck_clipboard::content::Content;
use deck_core::APP_NAME;
use gpui_kit::{App, AppContext as _, AsyncApp, ClipboardItem};
use std::sync::{Arc, Mutex};

/// Whether this system is like that. Elsewhere the toolkit hands everything to the system, which keeps it.
const IS_NEEDED: bool = cfg!(target_os = "linux");

/// The clipboard for what is copied in the viewer. Clones share it; any thread may use it.
#[derive(Clone)]
pub struct Copying {
    history: Clipboard,
    own: Arc<Mutex<Own>>,
}

#[derive(Default)]
struct Own {
    /// Opens the clipboard while the history does not run.
    open: Option<Factory<Arc<dyn Backend>>>,
    backend: Option<Arc<dyn Backend>>,
    /// What was copied last, and where.
    last: Option<(Arc<dyn Backend>, PutId)>,
}

impl Copying {
    pub(super) fn new(history: &Clipboard) -> Self {
        Self {
            history: history.clone(),
            own: Arc::default(),
        }
    }

    /// Opened with the first use.
    pub(super) fn set(&self, open: Factory<Arc<dyn Backend>>) {
        lock(&self.own).open = Some(open);
    }

    /// Whether pictures have to go through [`Self::copy`].
    pub fn takes_pictures(&self) -> bool {
        IS_NEEDED
    }

    /// Whether texts have to, too, so that they outlive the last window.
    fn takes_texts(&self) -> bool {
        IS_NEEDED && matches!(self.history.engine(), Err(ServiceError::Off(_)))
    }

    /// Puts something on the clipboard. Blocks. The error says why not, for the user.
    pub fn copy(&self, content: &Content) -> Result<(), String> {
        let backend = self.backend().map_err(|error| error.to_string())?;
        let put = backend.set(content, false);
        let put = put.map_err(|error| error.to_string())?;
        lock(&self.own).last = Some((backend, put));
        // What this process puts there itself is not reported to the history, unlike what the toolkit does.
        if let Ok(history) = self.history.engine()
            && history.status().paused.is_none()
            && history.config().keep.images
            && let Err(error) = history.add(content.clone(), Some(APP_NAME.to_owned()))
        {
            log::warn!("what was copied is not in the clipboard history: {error}");
        }
        Ok(())
    }

    /// Whether other programs still get from here what was copied.
    pub fn holds(&self) -> bool {
        let own = lock(&self.own);
        (own.last.as_ref()).is_some_and(|(backend, put)| backend.has(*put))
    }

    fn backend(&self) -> Result<Arc<dyn Backend>, ServiceError> {
        let problem = match self.history.backend() {
            Ok(backend) => return Ok(backend),
            Err(problem) => problem,
        };
        let mut own = lock(&self.own);
        if let Some(backend) = &own.backend {
            return Ok(backend.clone());
        }
        // Without one it is off, and says so.
        let open = own.open.clone().ok_or(match problem {
            ServiceError::Off(_) => ServiceError::Off(ServiceId::Clipboard),
            problem => problem,
        })?;
        let backend = open()?;
        own.backend = Some(backend.clone());
        Ok(backend)
    }
}

/// Copies a text of the viewer, so that it is there for as long as the user needs it.
pub(crate) fn copy_text(text: String, cx: &mut App) {
    let copying = Services::global(cx).copying.clone();
    if !copying.takes_texts() {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        return;
    }
    // The window may be closed before it is done, and the process would end with it.
    let copy = async move |cx: &mut AsyncApp| {
        let content = Content::text(text.clone());
        let copy = cx.background_spawn(async move { copying.copy(&content) });
        if let Err(error) = copy.await {
            log::info!("a text is only copied while the window is open: {error}");
            cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(text)));
        }
    };
    shell::spawn_unseen(copy, cx);
}
