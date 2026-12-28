//! The window with what was read; see [`ScanView`]. How it looks is in [`super::render`].

use super::actions::{Act, CodeSituation, Item, Part, TextSituation, for_code, for_text};
use super::{source, why};
use crate::builtin_keys;
use crate::clipboard::unopened;
use crate::services::{
    Delivery, Reading, ScanError, ScanSettings, Services, can_mark_secrets, deliver_read,
    deliver_secret, names_of,
};
use crate::shell::Wanted;
use crate::ui::picker::{Choice, Picker, PickerEvent};
use deck_clipboard::EntryId;
use deck_palette::query::Config;
use deck_vision::codes::Code;
use deck_vision::language::Tag;
use deck_vision::ocr::TextResult;
use deck_vision::payload::{Payload, is_risky_to_paste, visible};
use deck_vision::picture::Picture;
use gpui_kit::component::input::TextareaState;
use gpui_kit::component::menu::ShowContextMenu;
use gpui_kit::*;
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

actions!(
    scan,
    [
        /// Hands over the text that is being edited.
        DeliverEdited,
        /// Ends editing and keeps the changes.
        EndEditing,
    ]
);

pub(super) const EDITOR_CONTEXT: &str = "ScanEditor";
/// The longest side of the picture beside a list of codes, in pixels.
const THUMBNAIL: u32 = 400;
/// How long a text waits for the modifiers of the keys that accepted it, which would make another shortcut
/// of the one that pastes.
const LET_GO: Duration = Duration::from_secs(1);
/// What the id of a language begins with that is to be read besides the others.
const ALSO: &str = "also:";

pub(super) fn bind_keys(cx: &mut App) {
    let field = format!("{EDITOR_CONTEXT} > Input");
    for context in [field.as_str(), EDITOR_CONTEXT] {
        cx.bind_keys([
            builtin_keys::DELIVER_EDITED.bind(DeliverEdited, Some(context), cx),
            builtin_keys::CLOSE_SCAN.bind(EndEditing, Some(context), cx),
        ]);
    }
}

/// What the window around it needs to know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanEvent {
    /// The user is done; close the window.
    Dismiss,
    /// Close the window, and ask where to save the text.
    Save,
}

/// What was read, or is to be read. It outlives the window while the user chooses a file.
#[derive(Clone)]
pub struct Session {
    pub(super) wanted: Wanted,
    /// `None` until this window has the keyboard and can see what was copied.
    picture: Option<Picture>,
    /// The entry of the clipboard history that the picture is in.
    entry: Option<EntryId>,
    pub(super) languages: Vec<Tag>,
    /// In place of the one in the settings.
    delivery: Option<Delivery>,
    pub(super) text: TextState,
    pub(super) codes: CodesState,
    /// Whether the text has the line breaks of the picture; `None` is as in the settings.
    keep_lines: Option<bool>,
    pub(super) selected: usize,
}

#[derive(Clone)]
pub(super) enum TextState {
    Waiting,
    Read {
        result: Arc<TextResult>,
        /// What the user has made of it.
        edited: Option<String>,
    },
    Failed {
        reason: SharedString,
        needs_setup: bool,
    },
}

#[derive(Clone)]
pub(super) enum CodesState {
    Waiting,
    Read(Arc<FoundCodes>),
    Failed(SharedString),
}

pub(super) struct FoundCodes {
    pub codes: Vec<Code>,
    /// The picture, made small, if there are several codes to tell apart.
    pub thumbnail: Option<Arc<RenderImage>>,
    /// The size of the picture that [`Code::corners`] are in.
    pub size: (u32, u32),
}

impl FoundCodes {
    /// These, which were found in this picture.
    pub fn of(picture: &Picture, codes: Vec<Code>) -> Self {
        Self {
            thumbnail: (codes.len() > 1).then(|| thumbnail(picture)).flatten(),
            size: (picture.width(), picture.height()),
            codes,
        }
    }
}

impl Session {
    /// Codes that were read already.
    pub(super) fn of_codes(picture: Picture, found: FoundCodes, languages: Vec<Tag>) -> Self {
        Self {
            codes: CodesState::Read(Arc::new(found)),
            ..Self::new(Wanted::Code, picture, languages, None)
        }
    }

    /// A picture in which nothing was read yet. `delivery` is what Enter does with a text, if it is not
    /// what the settings say.
    pub fn new(
        wanted: Wanted,
        picture: Picture,
        languages: Vec<Tag>,
        delivery: Option<Delivery>,
    ) -> Self {
        Self {
            picture: Some(picture),
            ..Self::of_clipboard(wanted, languages, delivery)
        }
    }

    /// The picture that was copied, where only a window of ours that has the keyboard may look at the
    /// clipboard.
    pub fn of_clipboard(wanted: Wanted, languages: Vec<Tag>, delivery: Option<Delivery>) -> Self {
        Self {
            wanted,
            picture: None,
            entry: None,
            languages,
            delivery,
            text: TextState::Waiting,
            codes: CodesState::Waiting,
            keep_lines: None,
            selected: 0,
        }
    }

    /// Says in which entry of the clipboard history the picture is, if it is in one.
    pub fn of_entry(self, entry: Option<EntryId>) -> Self {
        Self { entry, ..self }
    }

    pub(super) fn codes(&self) -> &[Code] {
        match &self.codes {
            CodesState::Read(found) => &found.codes,
            _ => &[],
        }
    }

    pub(super) fn code(&self) -> Option<&Code> {
        self.codes().get(self.selected)
    }

    fn keeps_lines(&self, cx: &App) -> bool {
        let settings = || Services::global(cx).settings.get::<ScanSettings>();
        self.keep_lines.unwrap_or_else(|| settings().keep_lines)
    }

    /// The text to save, of what is shown now.
    pub fn to_save(&self, cx: &App) -> Option<String> {
        match self.wanted {
            Wanted::Text => match &self.text {
                TextState::Read {
                    edited: Some(text), ..
                } => Some(text.clone()),
                TextState::Read { result, .. } => Some(result.text(self.keeps_lines(cx))),
                _ => None,
            },
            Wanted::Code => match &self.code()?.payload {
                Payload::Text(text) => Some(text.clone()),
                _ => None,
            },
        }
    }

    /// The file to save, of what is shown now, and the name to suggest for it.
    pub fn file(&self, cx: &App) -> Option<(&'static str, Vec<u8>)> {
        let code = self.code().filter(|_| self.wanted == Wanted::Code);
        Some(match code.map(|code| (&code.payload, &code.bytes)) {
            Some((Payload::Contact(contact), _)) => {
                ("Contact.vcf", contact.file.clone().into_bytes())
            }
            Some((Payload::Event(event), _)) => ("Event.ics", event.file.clone().into_bytes()),
            Some((Payload::Binary, bytes)) => ("Scanned data.bin", bytes.clone()),
            _ => ("Scanned text.txt", self.to_save(cx)?.into_bytes()),
        })
    }
}

/// Something that the user has to say first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Question {
    /// Whether to paste the text of a code that has several lines.
    Paste(Delivery),
    /// Whether to copy a secret that cannot be marked as one.
    Secret(Part),
}

/// A text that is on its way out, and waits for the modifiers to be let go.
struct Picked {
    text: String,
    delivery: Delivery,
    _patience: Option<Task<()>>,
}

pub(super) struct Editor {
    pub field: Entity<TextareaState>,
}

/// What was read in a picture, and what can be done with it.
pub struct ScanView {
    pub(super) session: Session,
    /// The text as it is shown, and the words in it that may be wrong.
    pub(super) shown: SharedString,
    pub(super) doubtful: Vec<Range<usize>>,
    reading: Option<Task<()>>,
    looking: Option<Task<()>>,
    pub(super) editor: Option<Editor>,
    pub(super) picker: Option<Entity<Picker>>,
    pub(super) question: Option<Question>,
    /// Something that did not work.
    pub(super) problem: Option<SharedString>,
    pub(super) is_revealed: bool,
    pub(super) is_raw: bool,
    /// Whether the picture was removed from the clipboard history.
    pub(super) is_removed: bool,
    picked: Option<Picked>,
    pub(super) focus: FocusHandle,
    /// Where the menu of what is selected opens. It never has the keyboard.
    pub(super) current: FocusHandle,
    pub(super) scroll: ScrollHandle,
}

impl EventEmitter<ScanEvent> for ScanView {}

impl ScanView {
    /// Shows a session, and reads what was not read yet.
    pub fn new(session: Session, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            session,
            shown: SharedString::default(),
            doubtful: Vec::new(),
            reading: None,
            looking: None,
            editor: None,
            picker: None,
            question: None,
            problem: None,
            is_revealed: false,
            is_raw: false,
            is_removed: false,
            picked: None,
            focus: cx.focus_handle(),
            current: cx.focus_handle(),
            scroll: ScrollHandle::new(),
        };
        cx.on_release(|this, cx| {
            if let CodesState::Read(found) = &this.session.codes
                && let Some(picture) = &found.thumbnail
            {
                // The graphics card has it as well.
                cx.drop_image(picture.clone(), None);
            }
        })
        .detach();
        match this.session.picture {
            Some(_) => this.begin(cx),
            None if window.is_window_active() => this.take_copied(cx),
            None => {
                cx.observe_window_activation(window, |this, window, cx| {
                    let is_waiting = this.session.picture.is_none() && this.reading.is_none();
                    if is_waiting && window.is_window_active() {
                        this.take_copied(cx);
                    }
                })
                .detach();
            }
        }
        this.update_text(cx);
        this
    }

    /// Reads what was not read yet.
    fn begin(&mut self, cx: &mut Context<Self>) {
        match (self.session.wanted, &self.session.text, &self.session.codes) {
            (Wanted::Text, TextState::Waiting, _) => self.read(cx),
            (_, _, CodesState::Waiting) => self.look(cx),
            _ => {}
        }
    }

    /// Takes the picture that was copied, and reads it.
    fn take_copied(&mut self, cx: &mut Context<Self>) {
        let item = cx.read_from_clipboard();
        let picture = cx.background_spawn(async move { source::of_item(item) });
        self.reading = Some(cx.spawn(async move |this, cx| {
            let picture = picture.await;
            // Fails when the window was closed meanwhile.
            let _ = this.update(cx, |this, cx| match picture {
                Ok(picture) => {
                    this.session.picture = Some(picture);
                    this.begin(cx);
                }
                Err(reason) => {
                    let reason = SharedString::from(reason);
                    this.session.codes = CodesState::Failed(reason.clone());
                    this.session.text = TextState::Failed {
                        reason,
                        needs_setup: false,
                    };
                    cx.notify();
                }
            });
        }));
    }

    /// Gives it the keyboard.
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
    }

    /// Whether it is still reading what the user has asked for.
    pub fn is_reading(&self) -> bool {
        match self.session.wanted {
            Wanted::Text => matches!(self.session.text, TextState::Waiting),
            Wanted::Code => matches!(self.session.codes, CodesState::Waiting),
        }
    }

    /// The text that was read, as it is shown.
    pub fn text(&self) -> &str {
        &self.shown
    }

    /// Whether the picture is looked through for codes in the background.
    pub fn is_looking(&self) -> bool {
        matches!(self.session.codes, CodesState::Waiting)
    }

    /// How many codes there are, and which is selected.
    pub fn selected_code(&self) -> (usize, usize) {
        (self.session.codes().len(), self.session.selected)
    }

    pub(crate) fn session(&self) -> &Session {
        &self.session
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        let Some(picture) = self.session.picture.clone() else {
            return;
        };
        self.session.text = TextState::Waiting;
        self.problem = None;
        self.looking = None;
        let languages = self.session.languages.clone();
        let reading = Services::global(cx).scan.read_text(picture, languages);
        self.reading = follow(reading, cx, |this, read, cx| {
            this.session.text = match read {
                Ok(result) => TextState::Read {
                    result: Arc::new(result),
                    edited: None,
                },
                Err(error) => TextState::Failed {
                    needs_setup: error.needs_setup(),
                    reason: why(&error).into(),
                },
            };
            this.update_text(cx);
            // Somebody may have taken a code for a text, or there is one beside it.
            if this.is_looking() {
                this.look(cx);
            }
        });
        self.update_text(cx);
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        let Some(picture) = self.session.picture.clone() else {
            return;
        };
        let reading = (Services::global(cx).scan).read_codes(picture, FoundCodes::of);
        self.looking = follow(reading, cx, |this, found, cx| {
            this.session.codes = match found {
                Ok(found) => CodesState::Read(Arc::new(found)),
                Err(error) => CodesState::Failed(why(&error).into()),
            };
            cx.notify();
        });
        cx.notify();
    }

    fn update_text(&mut self, cx: &mut Context<Self>) {
        let keeps_lines = self.session.keeps_lines(cx);
        let (text, doubtful) = match &self.session.text {
            TextState::Read {
                edited: Some(text), ..
            } => (text.clone(), Vec::new()),
            TextState::Read { result, .. } => {
                (result.text(keeps_lines), result.doubtful(keeps_lines))
            }
            _ => Default::default(),
        };
        let shown = visible(&text);
        // The places are those in the text as it was read.
        self.doubtful = match shown == text {
            true => doubtful,
            false => Vec::new(),
        };
        self.shown = shown.into();
        cx.notify();
    }

    fn delivery(&self, cx: &App) -> Delivery {
        let settings = || Services::global(cx).settings.get::<ScanSettings>();
        let delivery = self.session.delivery;
        delivery.unwrap_or_else(|| settings().delivery)
    }

    /// What can be done now, with what is selected. The first is what Enter does.
    pub(super) fn items(&self, cx: &App) -> Vec<Item> {
        let delivery = self.delivery(cx);
        match self.session.wanted {
            Wanted::Text => {
                let text = self.session.to_save(cx).unwrap_or_default();
                let keeps = self.session.keeps_lines(cx);
                let joined = match &self.session.text {
                    TextState::Read {
                        edited: Some(text), ..
                    } => (join_lines(text) != *text).then_some(true),
                    TextState::Read { result, .. } => {
                        (result.text(true) != result.text(false)).then_some(keeps)
                    }
                    _ => None,
                };
                for_text(TextSituation {
                    delivery,
                    has_text: !text.is_empty(),
                    keeps_lines: joined,
                    can_read: self.can_read_again(),
                    has_code: !self.session.codes().is_empty(),
                })
            }
            Wanted::Code => {
                let now = CodeSituation {
                    delivery,
                    is_revealed: self.is_revealed,
                    is_raw: self.is_raw,
                    has_text: !matches!(self.session.text, TextState::Waiting),
                    has_entry: self.session.entry.is_some(),
                };
                let code = self.session.code();
                code.map_or_else(Vec::new, |code| for_code(code, now))
            }
        }
    }

    /// Whether there is a picture that is not being read now.
    pub(super) fn can_read_again(&self) -> bool {
        self.session.picture.is_some() && !self.is_reading()
    }

    pub(super) fn perform(&mut self, act: Act, window: &mut Window, cx: &mut Context<Self>) {
        self.problem = None;
        self.question = None;
        cx.notify();
        match act {
            Act::Deliver(delivery) => {
                let Some(text) = self.session.to_save(cx) else {
                    return;
                };
                let is_code = self.session.wanted == Wanted::Code;
                if is_code && delivery != Delivery::Copy && is_risky_to_paste(&text) {
                    self.question = Some(Question::Paste(delivery));
                    return;
                }
                self.deliver(text, delivery, window, cx);
            }
            Act::Copy(part) => {
                if part_of(self.session.code(), part).is_some_and(|(_, is_secret)| is_secret)
                    && !can_mark_secrets(Services::global(cx))
                {
                    self.question = Some(Question::Secret(part));
                    return;
                }
                self.copy(part, cx);
            }
            Act::Open => {
                if let Some(address) = self.session.code().and_then(address_of) {
                    self.open(&address, cx);
                }
            }
            Act::Search => {
                let Some(Payload::Product(number)) = self.session.code().map(|code| &code.payload)
                else {
                    return;
                };
                let config = Config::new(Services::global(cx).settings.get());
                match config.default_engine() {
                    Some(engine) => self.open(&engine.search_url(number), cx),
                    None => {
                        self.problem = Some("Every search engine is off in the settings.".into());
                    }
                }
            }
            Act::Reveal(is_revealed) => self.is_revealed = is_revealed,
            Act::ShowRaw(is_raw) => self.is_raw = is_raw,
            Act::EditText => self.edit(window, cx),
            Act::KeepLines(keeps) => {
                match &mut self.session.text {
                    TextState::Read {
                        edited: Some(text), ..
                    } => *text = join_lines(text),
                    _ => self.session.keep_lines = Some(keeps),
                }
                self.update_text(cx);
            }
            Act::ReadAgain => self.open_picker(true, window, cx),
            Act::SaveAs => cx.emit(ScanEvent::Save),
            Act::RemoveEntry => {
                let engine = Services::global(cx).clipboard.engine();
                if let (Some(entry), Ok(engine)) = (self.session.entry.take(), engine) {
                    // Its file goes with what is returned, as nobody brings it back.
                    drop(engine.remove(&[entry]));
                    self.is_removed = true;
                }
            }
            Act::ShowCode => self.show(Wanted::Code, window, cx),
            Act::ShowText => self.show(Wanted::Text, window, cx),
        }
    }

    /// What the user says to the question. The first answer is what Enter does.
    pub(super) fn answer(&mut self, is_first: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(question) = self.question.take() else {
            return;
        };
        cx.notify();
        match (question, is_first) {
            (Question::Paste(delivery), _) => {
                let Some(text) = self.session.to_save(cx) else {
                    return;
                };
                let delivery = match is_first {
                    true => Delivery::Copy,
                    false => delivery,
                };
                self.deliver(text, delivery, window, cx);
            }
            (Question::Secret(part), true) => self.copy(part, cx),
            (Question::Secret(_), false) => {}
        }
    }

    fn open(&mut self, address: &str, cx: &mut Context<Self>) {
        match Services::global(cx).finder.opener().open_url(address) {
            Ok(()) => cx.emit(ScanEvent::Dismiss),
            // Without the address, which may have a password in it.
            Err(error) => {
                self.problem = Some(crate::services::sentence(&unopened(error)).into());
            }
        }
    }

    fn copy(&mut self, part: Part, cx: &mut Context<Self>) {
        let Some((text, is_secret)) = part_of(self.session.code(), part) else {
            return;
        };
        // In front of the closing of the window, which is deferred, too: some desktops let only the
        // focused window copy.
        cx.defer(move |cx| match is_secret {
            true => deliver_secret(text, cx),
            false => deliver_read(text, Delivery::Copy, None, cx),
        });
        cx.emit(ScanEvent::Dismiss);
    }

    fn deliver(
        &mut self,
        text: String,
        delivery: Delivery,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let waits = delivery != Delivery::Copy && window.modifiers().modified();
        let patience = waits.then(|| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(LET_GO).await;
                // Fails when the window was closed meanwhile.
                let _ = this.update(cx, |this, cx| this.hand_over(cx));
            })
        });
        self.picked = Some(Picked {
            text,
            delivery,
            _patience: patience,
        });
        if !waits {
            self.hand_over(cx);
        }
    }

    /// Delivers what was accepted, and is done with it.
    pub(super) fn hand_over(&mut self, cx: &mut Context<Self>) {
        if let Some(Picked { text, delivery, .. }) = self.picked.take() {
            // As in `copy`.
            cx.defer(move |cx| deliver_read(text, delivery, None, cx));
            cx.emit(ScanEvent::Dismiss);
        }
    }

    fn show(&mut self, wanted: Wanted, window: &mut Window, cx: &mut Context<Self>) {
        self.end_editing(window, cx);
        self.session.wanted = wanted;
        (self.is_revealed, self.is_raw) = (false, false);
        self.scroll = ScrollHandle::new();
        self.focus(window, cx);
    }

    /// Selects a code. What was shown of another one is hidden again.
    pub(super) fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        if index != self.session.selected && index < self.session.codes().len() {
            self.session.selected = index;
            (self.is_revealed, self.is_raw) = (false, false);
            (self.question, self.problem) = (None, None);
            self.scroll = ScrollHandle::new();
            cx.notify();
        }
    }

    fn edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editor.is_some() {
            return;
        }
        let Some(text) = self.session.to_save(cx).filter(|text| !text.is_empty()) else {
            return;
        };
        let field = cx.new(|cx| {
            let mut field = TextareaState::new(window, cx);
            field.set_value(text, window, cx);
            field
        });
        self.editor = Some(Editor {
            field: field.clone(),
        });
        // The field can take the keyboard once it was drawn.
        window.defer(cx, move |window, cx| {
            field.update(cx, |field, cx| field.focus(window, cx));
        });
        cx.notify();
    }

    /// Keeps what was typed, and closes the field.
    pub(super) fn end_editing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.editor.take() else {
            return;
        };
        let typed = editor.field.read(cx).value().to_string();
        let was = self.session.to_save(cx);
        if let TextState::Read { edited, .. } = &mut self.session.text
            && was.as_ref() != Some(&typed)
        {
            *edited = Some(typed);
        }
        self.update_text(cx);
        self.focus(window, cx);
    }

    pub(super) fn deliver_edited(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.end_editing(window, cx);
        self.perform(Act::Deliver(self.delivery(cx)), window, cx);
    }

    /// Opens the list of languages to read in, or closes it.
    pub(super) fn open_picker(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        if !open || self.session.wanted != Wanted::Text {
            if self.picker.take().is_some() {
                self.focus(window, cx);
            }
            return;
        }
        let picker = cx.new(|cx| {
            Picker::new("Search languages", Vec::new(), window, cx)
                .with_note(Some("Looking for what is installed\u{2026}".into()))
        });
        cx.subscribe_in(&picker, window, |this, _, event, window, cx| {
            this.open_picker(false, window, cx);
            if let PickerEvent::Chosen(id) = event {
                this.read_in(id, cx);
            }
        })
        .detach();
        let scan = Services::global(cx).scan.clone();
        let status = cx.background_spawn(async move { scan.status() });
        let (list, used) = (picker.downgrade(), self.session.languages.clone());
        cx.spawn(async move |_, cx| {
            let status = status.await;
            // Fails when the list was closed meanwhile.
            let _ = list.update(cx, |list, cx| match status {
                Ok(Ok(status)) => {
                    list.set_choices(choices(&status.ready, &used), cx);
                    list.set_note("The page Scan says how to get more languages.", cx);
                }
                Ok(Err(error)) => list.set_note(why(&error.into()), cx),
                Err(error) => list.set_note(why(&error.into()), cx),
            });
        })
        .detach();
        self.picker = Some(picker);
    }

    fn read_in(&mut self, id: &str, cx: &mut Context<Self>) {
        match id.strip_prefix(ALSO) {
            Some(tag) => self.session.languages.push(Tag::new(tag)),
            None => self.session.languages = vec![Tag::new(id)],
        }
        // It would take the place of the new text.
        self.editor = None;
        self.read(cx);
    }

    /// Closes the innermost thing, and in the end the window.
    fn back(&mut self, cx: &mut Context<Self>) {
        match self.question.take() {
            Some(_) => cx.notify(),
            None => cx.emit(ScanEvent::Dismiss),
        }
    }

    pub(super) fn key_pressed(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Both have keys of their own.
        if self.editor.is_some() || self.picker.is_some() {
            return;
        }
        let key = &event.keystroke;
        // Enter presses a button that has the keyboard, and the arrows are for its list, too.
        let is_ours = self.focus.is_focused(window);
        if builtin_keys::CLOSE_SCAN.pressed(key) {
            self.back(cx);
        } else if self.question.is_some() {
            let is_first = builtin_keys::ACCEPT_SCAN.pressed(key);
            if !is_ours || !(is_first || builtin_keys::ACCEPT_SCAN_OTHERWISE.pressed(key)) {
                return;
            }
            self.answer(is_first, window, cx);
        } else if builtin_keys::SCAN_ACTIONS.pressed(key) {
            self.current.dispatch_action(&ShowContextMenu, window, cx);
        } else if is_ours && !key.modifiers.modified() && self.move_by(&key.key, window) {
            cx.notify();
        } else if is_ours && !key.modifiers.modified() && self.step(&key.key, cx) {
        } else {
            let items = self.items(cx);
            let item = (items.iter()).find(|item| item.key.is_some_and(|it| it.pressed(key)));
            let Some(item) = item.filter(|_| is_ours || key.modifiers.secondary(cx)) else {
                return;
            };
            self.perform(item.act, window, cx);
        }
        cx.stop_propagation();
    }

    /// Scrolls a text.
    fn move_by(&self, key: &str, window: &Window) -> bool {
        if self.session.wanted == Wanted::Code && self.session.codes().len() > 1 {
            return false;
        }
        let line = window.rem_size() * 1.25;
        let page = self.scroll.bounds().size.height - line;
        let by = match key {
            "down" => line,
            "up" => -line,
            "pagedown" => page,
            "pageup" => -page,
            "home" => -self.scroll.max_offset().y - page,
            "end" => self.scroll.max_offset().y + page,
            _ => return false,
        };
        let mut offset = self.scroll.offset();
        offset.y = (offset.y - by).clamp(-self.scroll.max_offset().y, px(0.0));
        self.scroll.set_offset(offset);
        true
    }

    /// Goes through the codes.
    fn step(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let last = self.session.codes().len().saturating_sub(1);
        let selected = self.session.selected;
        let next = match key {
            "down" => (selected + 1).min(last),
            "up" => selected.saturating_sub(1),
            "home" => 0,
            "end" => last,
            _ => return false,
        };
        self.select(next, cx);
        true
    }

    /// Says that the text could not be saved, in the window that is back for it.
    pub fn set_problem(&mut self, problem: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.problem = Some(problem.into());
        cx.notify();
    }
}

/// Tells the view what comes of a reading. The reading ends with the task.
fn follow<T: 'static>(
    reading: Result<Reading<T>, crate::services::ServiceError>,
    cx: &mut Context<ScanView>,
    done: impl FnOnce(&mut ScanView, Result<T, ScanError>, &mut Context<ScanView>) + 'static,
) -> Option<Task<()>> {
    Some(cx.spawn(async move |this, cx| {
        let read = match reading {
            Ok(reading) => reading.wait().await,
            Err(error) => Err(error.into()),
        };
        // Fails when the window was closed meanwhile.
        let _ = this.update(cx, |this, cx| done(this, read, cx));
    }))
}

/// A part of a code, and whether it is a secret.
fn part_of(code: Option<&Code>, part: Part) -> Option<(String, bool)> {
    let code = code?;
    let secret = match (&code.payload, part) {
        (Payload::Wifi(wifi), Part::Secret) => Some(wifi.password.as_ref()?),
        (Payload::OneTimePassword(otp), Part::Secret) => Some(otp.key.as_ref()?),
        _ => None,
    };
    if let Some(secret) = secret {
        return Some((secret.reveal().to_owned(), true));
    }
    let text = match (&code.payload, part) {
        (Payload::Link(link), Part::Whole) => link.url.clone(),
        (Payload::Wifi(wifi), Part::Network) => wifi.network.clone(),
        (Payload::Mail(mail), Part::Whole) => mail.to.join(", "),
        (Payload::Mail(mail), Part::Body) => mail.body.clone(),
        (Payload::Phone(phone), Part::Whole) => phone.number.clone(),
        (Payload::Message(message), Part::Whole) => message.number.clone(),
        (Payload::Message(message), Part::Body) => message.body.clone(),
        (Payload::Place(place), Part::Whole) => place.coordinates(),
        (Payload::Contact(contact), Part::Whole) => contact.text(),
        (Payload::Event(event), Part::Whole) => event.text(),
        (_, Part::Whole) => return Some((code.text.clone(), code.payload.is_secret())),
        _ => return None,
    };
    Some((text, false))
}

/// What opens the application that a code is for. Never an address of a kind that is not known here.
fn address_of(code: &Code) -> Option<String> {
    match &code.payload {
        Payload::Link(link) => Some(link.url.clone()),
        Payload::Mail(mail) => Some(mail.address()),
        Payload::Phone(phone) => Some(phone.address()),
        Payload::Message(message) => Some(message.address()),
        Payload::Place(place) => Some(place.address()),
        _ => None,
    }
}

/// The languages to read in: one of those that are ready alone, or one more.
fn choices(ready: &[Tag], used: &[Tag]) -> Vec<Choice> {
    let used: Vec<&Tag> = used.iter().filter(|tag| ready.contains(tag)).collect();
    let choice = |tag: &Tag, id: String, section: String| Choice {
        id,
        title: tag.name().to_owned().into(),
        detail: (tag.language())
            .map(|language| language.own_name)
            .filter(|own| *own != tag.name())
            .unwrap_or_default()
            .into(),
        section: section.into(),
        ..Choice::default()
    };
    let alone = ready.iter().map(|tag| {
        choice(
            tag,
            tag.as_str().to_owned(),
            "Read in this language alone".into(),
        )
    });
    let names: Vec<Tag> = used.iter().map(|tag| (*tag).clone()).collect();
    let more = ready
        .iter()
        .filter(|tag| !used.is_empty() && !used.contains(tag))
        .map(|tag| {
            let section = format!("Together with {}", names_of(&names));
            choice(tag, format!("{ALSO}{}", tag.as_str()), section)
        });
    alone.chain(more).collect()
}

/// Each paragraph on one line.
fn join_lines(text: &str) -> String {
    let mut joined = String::with_capacity(text.len());
    let mut lines = text.lines().map(str::trim_end).peekable();
    while let Some(line) = lines.next() {
        joined.push_str(line);
        match lines.peek() {
            Some(next) if !line.is_empty() && !next.is_empty() => joined.push(' '),
            // The empty line between two paragraphs goes.
            Some(_) if !line.is_empty() => joined.push('\n'),
            _ => {}
        }
    }
    joined
}

/// The picture with sides of at most [`THUMBNAIL`].
fn thumbnail(picture: &Picture) -> Option<Arc<RenderImage>> {
    let frame = picture.frame();
    let pixels: Vec<u8> = frame.rows(0).flatten().copied().collect();
    let whole = image::RgbaImage::from_raw(frame.width(), frame.height(), pixels)?;
    let share = THUMBNAIL as f32 / frame.width().max(frame.height()) as f32;
    let side = |side: u32| ((side as f32 * share.min(1.0)) as u32).max(1);
    // Blue is first in it, which makes no difference here.
    let small = image::imageops::thumbnail(&whole, side(frame.width()), side(frame.height()));
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(small)])))
}

impl Focusable for ScanView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn lines_are_joined_within_a_paragraph() {
        assert_eq!(
            join_lines("one \ntwo\n\nthree\nfour"),
            "one two\nthree four"
        );
        assert_eq!(join_lines("one line"), "one line");
        assert_eq!(join_lines("a\nb\n"), "a b");
        assert_eq!(join_lines(""), "");
        let once = join_lines("a\nb\n\nc");
        assert_eq!(
            join_lines(&once),
            "a b c",
            "a line break is one, however it came about"
        );
    }

    #[test]
    fn a_language_is_offered_alone_and_as_one_more() {
        let tags = ["en", "de", "uk"].map(Tag::new);
        let ids = |used: &[Tag]| -> Vec<String> {
            let choices = choices(&tags, used).into_iter();
            choices.map(|choice| choice.id).collect()
        };
        assert_eq!(ids(&tags[..1]), ["en", "de", "uk", "also:de", "also:uk"]);
        assert_eq!(ids(&[Tag::new("fr")]), ["en", "de", "uk"]);
        assert_eq!(ids(&tags), ["en", "de", "uk"]);
    }
}
