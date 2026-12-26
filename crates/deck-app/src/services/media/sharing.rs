//! What the user shares, and the one place that decides whether a dialog of the desktop may open.
//!
//! Every opening of a screen, window or camera goes through [`Media::open_shared`]:
//!
//! 1. One question at a time: whoever could open a dialog waits for the one that is open.
//! 2. With a permit from [`Media::ask`] it is opened, and the desktop may ask. The permit is used up.
//! 3. What is refused stays refused: an error, and the desktop hears nothing.
//! 4. A remembered choice is opened. The desktop asks only if that choice is of no use any more, which
//!    nobody can know before.
//! 5. A picker without a choice is an error, too. Only where the system has nobody to ask, it shows what
//!    [`CaptureBackend::without_question`] says.
//!
//! A refusal in step 4 came to a question that nobody had asked for. The other remembered choices are
//! likely as old, so none of them is tried any more ([`NotShared::Skipped`]): one refusal, not one for
//! every screen. Nothing but the user brings a source back: no time, no page and no restart. A lacking
//! permission of the system is the exception: it is looked for whenever sources are listed.
//!
//! A question that is still open when the program ends was not answered, which is a no as well.

use super::{CaptureBackend, CaptureSpec, Media, MediaError, VideoSource, picker};
use crate::services::state::lock;
use deck_capture::{CaptureError, CaptureOptions, CaptureStream, NotShared, PickTarget};
use deck_core::media::{SourceId, SourceInfo, SourceKind, VideoFrame};
use deck_macos::Permission;
use deck_recorder::{SourceError, SourceSpec};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// How long what was asked for stays open, so that whoever shows or records it can take it over. Not every
/// desktop remembers the choice.
const HANDOVER: Duration = Duration::from_secs(2);
const PICKERS: [PickTarget; 3] = [PickTarget::Display, PickTarget::Window, PickTarget::Any];

/// Whether a source can be opened without asking the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sharing {
    /// It is open, or can be.
    Ready,
    /// The user has not chosen yet what it shows.
    NotChosen,
    /// The user or the system does not want it to be shared.
    NotShared(NotShared),
}

/// Why something is not opened.
#[derive(Debug, Clone)]
struct Refusal {
    why: NotShared,
    /// What the system said about a lacking permission, with the way to get it.
    told: Option<CaptureError>,
}

impl Refusal {
    fn error(&self) -> MediaError {
        match &self.told {
            Some(error) => MediaError::Capture(error.clone()),
            None => MediaError::NotShared(self.why),
        }
    }
}

#[derive(Default)]
struct State {
    refused: HashMap<String, Refusal>,
    /// What the user has asked for and nobody has opened yet, each with the number of its asking.
    permits: HashMap<String, u64>,
    /// The number of the last asking.
    asked: u64,
    /// What is being opened with a permit.
    asking: HashSet<String>,
    /// The pickers that are being opened without one. Their remembered choice may be used up already.
    trying: HashSet<String>,
    /// What is open now.
    open: HashSet<String>,
    /// The kinds of picker that open without a question, because there is nobody to ask.
    unasked: HashSet<PickTarget>,
}

/// The state of all sources, by the key of [`key_of`].
#[derive(Default)]
pub(super) struct Shares {
    state: Mutex<State>,
    /// Held while a dialog may be open.
    question: Mutex<()>,
    /// Keeps the answers. Also while the service stops: the last one may be the one that ends it.
    store: OnceLock<Arc<dyn CaptureBackend>>,
}

/// A source is open for as long as this lives.
pub(super) struct OpenShare(Media, String);

impl Drop for OpenShare {
    fn drop(&mut self) {
        let Self(media, key) = self;
        lock(&media.0.shares.state).open.remove(key);
        // Not every desktop remembers what was chosen.
        let id = SourceId::from(key.as_str());
        if Media::is_picker(&id) && !media.remembers_choice(&id) {
            media.0.changes.publish(());
        }
    }
}

/// Somebody opens a source for as long as this lives.
struct Opening<'a>(&'a Media, &'a str);

impl Drop for Opening<'_> {
    fn drop(&mut self) {
        let mut state = lock(&self.0.0.shares.state);
        state.asking.remove(self.1);
        state.trying.remove(self.1);
    }
}

/// The name under which the answer for a source is known; `None` if nobody can refuse it.
fn key_of(spec: &CaptureSpec) -> Option<String> {
    match spec {
        CaptureSpec::Picker { key, .. } => Some(key.clone()),
        CaptureSpec::PortalCamera { .. } => Some("portal:camera".to_owned()),
        CaptureSpec::Display { id } => Some(format!("display:{id}")),
        CaptureSpec::Window { id, .. } => Some(format!("window:{id}")),
        CaptureSpec::Camera { id } => Some(format!("camera:{id}")),
        _ => None,
    }
}

/// Whether opening this can show a dialog of the desktop that no other may lie upon.
const fn may_ask(spec: &CaptureSpec) -> bool {
    matches!(
        spec,
        CaptureSpec::Picker { .. } | CaptureSpec::PortalCamera { .. }
    )
}

const fn is_picker(spec: &CaptureSpec) -> bool {
    matches!(spec, CaptureSpec::Picker { .. })
}

/// Whether the answer is still about the same source after a restart, and nobody else keeps it. The system
/// keeps its permissions, and the id of a window is that of another one by then.
fn is_kept(key: &str, why: NotShared) -> bool {
    why != NotShared::NoPermission && !key.starts_with("window:")
}

impl Shares {
    /// Takes over what the user refused before the last start.
    pub fn load(&self, capture: &Arc<dyn CaptureBackend>) {
        let known = capture.not_shared().into_iter();
        let known = known.map(|(key, why)| (key, Refusal { why, told: None }));
        lock(&self.state).refused.extend(known);
        let _ = self.store.set(capture.clone());
    }

    /// Forgets lacking permissions of what is listed without a complaint now.
    pub fn follow_listing(&self, listing: &[(SourceInfo, CaptureSpec)], problems: &[CaptureError]) {
        let lacks = |is_screen: bool| {
            problems.iter().any(|problem| {
                matches!(problem, CaptureError::PermissionDenied { hint, .. }
                    if (Permission::mentioned_in(hint) == Some(Permission::ScreenRecording))
                        == is_screen)
            })
        };
        let (no_screens, no_cameras) = (lacks(true), lacks(false));
        let mut state = lock(&self.state);
        for (_, spec) in listing {
            let is_allowed = match spec {
                CaptureSpec::Display { .. } | CaptureSpec::Window { .. } => !no_screens,
                CaptureSpec::Camera { .. } => !no_cameras,
                // Nobody can tell without asking.
                _ => false,
            };
            if is_allowed
                && let Some(key) = key_of(spec)
                && (state.refused.get(&key)).is_some_and(|it| it.why == NotShared::NoPermission)
            {
                state.refused.remove(&key);
            }
        }
    }
}

impl Media {
    /// Opens a screen, window or camera if that is all right with the user, see the [module](self).
    pub(super) fn open_shared(
        &self,
        spec: &CaptureSpec,
        options: &CaptureOptions,
    ) -> Result<(CaptureStream, Option<OpenShare>), MediaError> {
        let Some(key) = key_of(spec) else {
            return Ok((self.0.capture.get()?.open(spec, options)?, None));
        };
        let shares = &self.0.shares;
        // Nobody waits for the answer to another question only to hear a no. But while the user is being
        // asked for this very source, the old refusal says nothing: wait for the answer.
        let is_being_asked = {
            let state = lock(&shares.state);
            state.permits.contains_key(&key) || state.asking.contains(&key)
        };
        if !is_being_asked {
            self.look(spec, &key)?;
        }
        let _turn = may_ask(spec).then(|| lock(&shares.question));
        let has_permit = {
            let mut state = lock(&shares.state);
            let has_permit = state.permits.remove(&key).is_some();
            if has_permit {
                state.asking.insert(key.clone());
            }
            has_permit
        };
        let opening = Opening(self, &key);
        let shown = match has_permit {
            true => spec.clone(),
            false => {
                let shown = self.look(spec, &key)?;
                if may_ask(&shown) {
                    lock(&shares.state).trying.insert(key.clone());
                }
                shown
            }
        };
        let opened = self.0.capture.get()?.open(&shown, options);
        match opened {
            Ok(stream) => {
                self.forget_refusal_of(&key);
                lock(&shares.state).open.insert(key.clone());
                drop(opening);
                if has_permit {
                    self.0.changes.publish(());
                }
                Ok((stream, Some(OpenShare(self.clone(), key))))
            }
            Err(error) => {
                let why = error.refusal();
                let error = self.learn(&key, error);
                let is_no = matches!(
                    why,
                    Some(NotShared::Declined | NotShared::Dismissed | NotShared::Unanswered)
                );
                if is_no && !has_permit && is_picker(spec) {
                    self.skip_others(&key);
                }
                if why.is_none() && has_permit {
                    // The user has said yes, and something else is wrong.
                    self.forget_refusal_of(&key);
                }
                drop(opening);
                self.0.changes.publish(());
                Err(error)
            }
        }
    }

    /// What the end of a source means for the next time.
    pub(super) fn ended(&self, spec: &CaptureSpec, error: CaptureError) -> MediaError {
        match key_of(spec) {
            Some(key) if error.refusal().is_some() => {
                let error = self.learn(&key, error);
                self.0.changes.publish(());
                error
            }
            _ => error.into(),
        }
    }

    /// Steps 3 to 5: what to open.
    fn look(&self, spec: &CaptureSpec, key: &str) -> Result<CaptureSpec, MediaError> {
        if let Some(refusal) = lock(&self.0.shares.state).refused.get(key) {
            return Err(refusal.error());
        }
        // While the service stops, that is the error.
        let capture = self.0.capture.get()?;
        match spec {
            // Not the picker itself: a portal that comes up in this moment would ask.
            CaptureSpec::Picker { target, .. } if !capture.remembers(key) => {
                (capture.without_question(*target)).ok_or(MediaError::NotChosen)
            }
            _ => Ok(spec.clone()),
        }
    }

    /// Finds out which pickers have nobody to ask. Not for the main thread.
    pub(super) fn follow_pickers(&self, capture: &dyn CaptureBackend) {
        let unasked = PICKERS.into_iter();
        let unasked = unasked.filter(|target| capture.without_question(*target).is_some());
        let unasked = unasked.collect();
        lock(&self.0.shares.state).unasked = unasked;
    }

    /// Whether opening this id shows no dialog: it is not one that asks, the user has picked something for it
    /// before, or there is nobody to ask. Cheap.
    pub fn remembers_choice(&self, id: &SourceId) -> bool {
        let Some(target) = picker(id) else {
            return true;
        };
        let is_known = {
            let state = lock(&self.0.shares.state);
            state.unasked.contains(&target) || state.trying.contains(id.as_str())
        };
        is_known || (self.0.capture.get()).is_ok_and(|capture| capture.remembers(id.as_str()))
    }

    /// Takes questions that are still open for unanswered ones, because the program ends. Those that the
    /// user has asked for keep the answer they had.
    pub(super) fn end_questions(&self) {
        let open: Vec<String> = lock(&self.0.shares.state).trying.iter().cloned().collect();
        for key in open {
            let why = NotShared::Unanswered;
            log::info!("{key} is not opened again by itself: {why}");
            self.refuse(&key, Refusal { why, told: None });
        }
    }

    /// Remembers a refusal, and returns the error for whoever wanted the source.
    fn learn(&self, key: &str, error: CaptureError) -> MediaError {
        let Some(why) = error.refusal() else {
            return error.into();
        };
        log::info!("{key} is not opened again by itself: {why}");
        let told = (why == NotShared::NoPermission).then_some(error);
        let refusal = Refusal { why, told };
        let error = refusal.error();
        self.refuse(key, refusal);
        error
    }

    fn refuse(&self, key: &str, refusal: Refusal) {
        let why = refusal.why;
        {
            let mut state = lock(&self.0.shares.state);
            state.permits.remove(key);
            state.refused.insert(key.to_owned(), refusal);
        }
        self.keep(key, is_kept(key, why).then_some(why));
    }

    /// Ends the round after a refusal that came to a question of the program itself.
    fn skip_others(&self, refused: &str) {
        let Some(capture) = self.0.shares.store.get() else {
            return;
        };
        for key in capture.remembered() {
            let is_free = {
                let state = lock(&self.0.shares.state);
                key != refused
                    && !state.open.contains(&key)
                    && !state.permits.contains_key(&key)
                    && !state.refused.contains_key(&key)
            };
            if is_free {
                let why = NotShared::Skipped;
                self.refuse(&key, Refusal { why, told: None });
            }
        }
    }

    fn forget_refusal_of(&self, key: &str) {
        if lock(&self.0.shares.state).refused.remove(key).is_some() {
            self.keep(key, None);
        }
    }

    fn keep(&self, key: &str, why: Option<NotShared>) {
        if let Some(capture) = self.0.shares.store.get()
            && let Err(error) = capture.set_not_shared(key, why)
        {
            log::warn!("{key}: {error}");
        }
    }

    /// What is opened for a screen, window or camera, by the last list. Cheap.
    pub(super) fn capture_of(&self, source: &SourceSpec) -> Option<CaptureSpec> {
        let id = Self::shared_id(source)?;
        if let Some(target) = picker(id) {
            let key = id.as_str().to_owned();
            return Some(CaptureSpec::Picker { target, key });
        }
        let listing = lock(&self.0.listing);
        let listed = |is_it: &dyn Fn(&SourceInfo) -> bool| {
            let mut sources = listing.iter();
            let found = sources.find(|(info, _)| is_it(info));
            found.map(|(_, spec)| spec.clone())
        };
        if let Some(found) = listed(&|info| info.id == *id) {
            return Some(found);
        }
        let id = id.as_str().to_owned();
        Some(match source {
            // After a restart the window has another id. The same title is the next best thing.
            SourceSpec::Window { title, .. } => {
                let is_same = |info: &SourceInfo| {
                    info.kind == SourceKind::Window && !title.is_empty() && info.name == *title
                };
                listed(&is_same).unwrap_or_else(|| CaptureSpec::Window {
                    id,
                    app: String::new(),
                    title: title.clone(),
                })
            }
            SourceSpec::Camera { .. } => CaptureSpec::Camera { id },
            _ => CaptureSpec::Display { id },
        })
    }

    /// The name under which the answer for a source is known.
    fn share_of(&self, source: &SourceSpec) -> Option<String> {
        key_of(&self.capture_of(source)?)
    }

    /// The id of a source that the user or the system can refuse.
    pub fn shared_id(source: &SourceSpec) -> Option<&SourceId> {
        match source {
            SourceSpec::Display { id }
            | SourceSpec::Window { id, .. }
            | SourceSpec::Camera { id } => Some(id),
            _ => None,
        }
    }

    /// Whether this source can be opened without asking the user, and if not, why. Cheap.
    pub fn sharing(&self, source: &SourceSpec) -> Sharing {
        let Some(key) = self.share_of(source) else {
            return Sharing::Ready;
        };
        {
            let state = lock(&self.0.shares.state);
            // First, because one that was stopped is open for a moment longer.
            if let Some(refusal) = state.refused.get(&key) {
                return Sharing::NotShared(refusal.why);
            }
            if state.open.contains(&key) {
                return Sharing::Ready;
            }
        }
        match self.remembers_choice(&key.into()) {
            true => Sharing::Ready,
            false => Sharing::NotChosen,
        }
    }

    /// Whether the user was asked for this source and has not answered yet, or is about to be asked.
    pub fn is_asking(&self, source: &SourceSpec) -> bool {
        self.share_of(source).is_some_and(|key| {
            let state = lock(&self.0.shares.state);
            state.asking.contains(&key) || state.permits.contains_key(&key)
        })
    }

    /// What the system said when it did not allow this source.
    pub fn lacking_permission(&self, source: &SourceSpec) -> Option<CaptureError> {
        let key = self.share_of(source)?;
        let state = lock(&self.0.shares.state);
        state.refused.get(&key)?.told.clone()
    }

    /// Opens this source at once, and lets the desktop ask the user for it. Only for a button that says so.
    /// Does nothing if the source is shared already. Whoever shows or records it has to open it in the
    /// next moments; that waits for the same answer.
    pub fn ask(&self, source: &SourceSpec) {
        if self.sharing(source) == Sharing::Ready {
            return;
        }
        let Some(spec) = self.capture_of(source) else {
            return;
        };
        let Some(key) = key_of(&spec) else {
            return;
        };
        let Some(permit) = self.permit(&key) else {
            return;
        };
        let this = self.clone();
        let spawned = std::thread::Builder::new()
            .name("ask to share".into())
            .spawn(move || {
                let opened = this.open_video_source(VideoSource::Capture(spec));
                // It is still there if somebody else was opening the source already. A later asking for
                // the same source is not ours to take back.
                this.take_back(&key, permit);
                match opened {
                    Ok(stream) => this.hand_over(&stream),
                    Err(error) => log::info!("{key} was asked for: {error}"),
                }
            });
        if let Err(error) = spawned {
            log::error!("nobody is asked for a source: {error}");
        }
    }

    /// Keeps a source open for a moment.
    fn hand_over(&self, _stream: &super::Stream<VideoFrame>) {
        let until = Instant::now() + HANDOVER;
        while Instant::now() < until && self.0.capture.get().is_ok() {
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Asks for what [`Media::new_picker_id`] has made and nobody has yet, and says whether the user chose something. A refusal is
    /// forgotten with the source. Blocks until the answer.
    pub fn open_chosen(&self, id: &SourceId) -> Result<(), MediaError> {
        let permit = self.permit(id.as_str());
        let opened = self.open_video(id).map(drop);
        if let Some(permit) = permit {
            self.take_back(id.as_str(), permit);
        }
        if opened.is_err() {
            self.forget_refusal(id);
        }
        opened
    }

    /// Lets the next opening of this source ask the user. None if it is being asked for already.
    fn permit(&self, key: &str) -> Option<u64> {
        let permit = {
            let mut state = lock(&self.0.shares.state);
            if state.asking.contains(key) || state.permits.contains_key(key) {
                None
            } else {
                state.asked += 1;
                let number = state.asked;
                state.permits.insert(key.to_owned(), number);
                Some(number)
            }
        };
        if permit.is_some() {
            self.0.changes.publish(());
        }
        permit
    }

    /// Takes back the permit of one asking, if nobody has used it. A newer one for the same source stays.
    fn take_back(&self, key: &str, permit: u64) {
        let had = {
            let mut state = lock(&self.0.shares.state);
            let is_ours = state.permits.get(key) == Some(&permit);
            is_ours && state.permits.remove(key).is_some()
        };
        if had {
            self.0.changes.publish(());
        }
    }

    /// Asks for nothing any more that waits for the answer to another question. For when the user has left
    /// the page with the buttons.
    pub fn take_back_all(&self) {
        let permits = std::mem::take(&mut lock(&self.0.shares.state).permits);
        if !permits.is_empty() {
            self.0.changes.publish(());
        }
    }

    /// The same for the refusal of what the user picked for this id.
    pub(super) fn forget_refusal(&self, id: &SourceId) {
        lock(&self.0.shares.state).permits.remove(id.as_str());
        self.forget_refusal_of(id.as_str());
    }

    /// Whether the recorder did not get a source because the user has not chosen it, or does not share it.
    pub fn is_unshared(error: &SourceError) -> bool {
        const REASONS: [NotShared; 6] = [
            NotShared::Declined,
            NotShared::Dismissed,
            NotShared::Unanswered,
            NotShared::Stopped,
            NotShared::Skipped,
            NotShared::NoPermission,
        ];
        let SourceError::Denied(text) = error else {
            return false;
        };
        *text == MediaError::NotChosen.to_string()
            || REASONS.iter().any(|why| *text == why.to_string())
    }
}
