//! An open conversation: what was said, the answer that is arriving, and what went wrong.
//!
//! It belongs to no window, so an answer goes on while nobody looks. Views follow its
//! [`SessionEvent`]s, which say exactly what changed: a piece of text touches one text and not the
//! thread.

use super::failure::{Failure, Fix};
use super::history::{self, Job};
use crate::services::{AiServiceError, Services};
use deck_ai::{
    AiError, AiSettings, ChatEvent, ChatHandle, Completion, Conversation, ConversationId, Message,
    Role, StopReason, ToolActivity, ToolStatus, Turn, Usage,
};
use deck_core::flume::Sender;
use gpui_kit::{Context, EventEmitter, SharedString, Task};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// How long the pieces of an answer are collected before they are shown together. Short enough to
/// look like a stream, long enough that a fast model does not cost a frame per word.
const COLLECT: Duration = Duration::from_millis(40);

/// What a tool did, as the thread shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tool {
    id: String,
    /// Its name, such as "Read".
    pub name: String,
    /// What it works on, such as a file.
    pub detail: String,
    /// How far it is.
    pub status: ToolStatus,
}

/// What is known about an answer beyond what is stored with it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Note {
    /// The tools a command line tool used on the way.
    pub tools: Vec<Tool>,
    /// The user ended it.
    pub stopped: bool,
    /// Why it ended early, if it did.
    pub cut: Option<SharedString>,
}

/// The answer that is arriving.
pub struct Live {
    /// Ends the answer when it is dropped.
    handle: ChatHandle,
    /// Who answers.
    pub provider: SharedString,
    /// The text so far.
    pub text: String,
    /// The reasoning so far.
    pub thinking: String,
    /// What it did so far.
    pub tools: Vec<Tool>,
    usage: Option<Usage>,
    /// When it was asked for.
    pub since: Instant,
    _events: Task<()>,
}

/// What comes after the last turn.
pub enum Tail<'a> {
    /// The answer that is arriving.
    Live(&'a Live),
    /// Why there is no answer, or only a part of one.
    Failed(&'a Failure),
    /// A question without an answer: it was stopped, or the application ended meanwhile.
    Unanswered,
    /// Nothing.
    None,
}

/// What changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionEvent {
    /// The rows from this one on are other ones, or there are more or fewer. `keep` rows still have
    /// the text they had.
    Rows {
        /// The first row to draw again.
        from: usize,
        /// How many rows, from the start, have the same text as before.
        keep: usize,
    },
    /// The answer got longer. It says which row, because an answer that ended at the same moment
    /// is one of the turns by the time somebody hears of this.
    Text {
        /// The row of the answer.
        row: usize,
        /// What was added.
        added: String,
    },
    /// The reasoning got longer.
    Thinking,
    /// A tool started or ended.
    Tools,
    /// The title, the provider, the model or the draft is another one.
    Details,
}

/// An open conversation.
pub struct Session {
    services: Services,
    files: Sender<Job>,
    conversation: Conversation,
    notes: HashMap<usize, Note>,
    live: Option<Live>,
    failure: Option<Failure>,
    /// It is being read from the disk.
    loading: bool,
    /// Its file could not be read. Nothing may write it: what is in it may still be saved.
    unreadable: bool,
    /// A title that was given while the file was being read.
    renamed: Option<String>,
    /// It was deleted, so nothing may write it again.
    deleted: bool,
    /// The answer that is being asked for again, until there is another one.
    replaced: Option<Replaced>,
    draft: SharedString,
}

/// What followed a question that is asked again.
struct Replaced {
    turns: Vec<Turn>,
    notes: HashMap<usize, Note>,
}

impl EventEmitter<SessionEvent> for Session {}

impl Session {
    /// A conversation that has not begun.
    pub fn new(services: Services, files: Sender<Job>) -> Self {
        Self {
            services,
            files,
            conversation: Conversation::new(),
            notes: HashMap::new(),
            live: None,
            failure: None,
            loading: false,
            unreadable: false,
            renamed: None,
            deleted: false,
            replaced: None,
            draft: SharedString::default(),
        }
    }

    /// A conversation whose file is being read.
    pub fn loading(id: ConversationId, services: Services, files: Sender<Job>) -> Self {
        let mut this = Self::new(services, files);
        this.conversation.id = id;
        this.loading = true;
        this
    }

    /// The file was read, or not.
    pub(super) fn loaded(
        &mut self,
        result: Result<Box<Conversation>, String>,
        cx: &mut Context<Self>,
    ) {
        if !self.loading {
            return;
        }
        self.loading = false;
        match result {
            Ok(conversation) => {
                self.conversation = *conversation;
                if let Some(title) = self.renamed.take() {
                    history::rename(&mut self.conversation, &title);
                    self.save();
                }
            }
            Err(error) => {
                self.unreadable = true;
                self.renamed = None;
                self.failure = Some(Failure::new(
                    "This conversation could not be read",
                    format!(
                        "Its file was left as it is. {}",
                        super::failure::sentence(&error)
                    ),
                    vec![Fix::Reload, Fix::NewChat],
                ));
            }
        }
        cx.emit(SessionEvent::Details);
        self.rows(0, 0, cx);
    }

    /// Reads the file again, after that failed.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        if !self.unreadable {
            return;
        }
        self.unreadable = false;
        self.failure = None;
        self.loading = true;
        // Fails only if the thread is gone, which the hub has reported.
        let _ = self.files.send(Job::Load(self.conversation.id.clone()));
        cx.emit(SessionEvent::Details);
        self.rows(0, 0, cx);
    }

    /// The conversation as it is stored.
    pub fn conversation(&self) -> &Conversation {
        &self.conversation
    }

    /// Its id.
    pub fn id(&self) -> &ConversationId {
        &self.conversation.id
    }

    /// What was said.
    pub fn turns(&self) -> &[Turn] {
        &self.conversation.turns
    }

    /// What else is known about a turn.
    pub fn note(&self, turn: usize) -> Option<&Note> {
        self.notes.get(&turn)
    }

    /// Whether it is still being read.
    pub fn is_loading(&self) -> bool {
        self.loading
    }

    /// Whether its file could not be read, so that nothing can be asked in it.
    pub fn is_unreadable(&self) -> bool {
        self.unreadable
    }

    /// Whether an answer is arriving.
    pub fn is_answering(&self) -> bool {
        self.live.is_some()
    }

    /// Whether nothing was said yet.
    pub fn is_blank(&self) -> bool {
        self.conversation.turns.is_empty() && !self.loading && self.failure.is_none()
    }

    /// What stands below the last turn.
    pub fn tail(&self) -> Tail<'_> {
        if let Some(live) = &self.live {
            Tail::Live(live)
        } else if let Some(failure) = &self.failure {
            Tail::Failed(failure)
        } else if self
            .conversation
            .turns
            .last()
            .is_some_and(|turn| turn.message.role == Role::User)
        {
            Tail::Unanswered
        } else {
            Tail::None
        }
    }

    /// How many rows the thread has: the turns and what follows them.
    pub fn row_count(&self) -> usize {
        self.conversation.turns.len() + usize::from(!matches!(self.tail(), Tail::None))
    }

    /// The turn of the last question.
    pub fn last_question(&self) -> Option<usize> {
        self.conversation
            .turns
            .iter()
            .rposition(|turn| turn.message.role == Role::User)
    }

    /// The text of the answer that is arriving, once there is some.
    pub fn live_text(&self) -> Option<&str> {
        let live = self.live.as_ref()?;
        (!live.text.is_empty()).then_some(live.text.as_str())
    }

    /// The text of the last answer, also while it arrives.
    pub fn last_answer(&self) -> Option<&str> {
        if let Some(text) = self.live_text() {
            return Some(text);
        }
        self.conversation
            .turns
            .iter()
            .rev()
            .find(|turn| turn.message.role == Role::Assistant)
            .map(|turn| turn.message.content.as_str())
    }

    /// What was typed and not sent.
    pub fn draft(&self) -> &SharedString {
        &self.draft
    }

    /// Notes what is typed. The field that it comes from needs no event.
    pub fn note_draft(&mut self, draft: impl Into<SharedString>) {
        self.draft = draft.into();
    }

    /// Puts a text into the field.
    pub fn set_draft(&mut self, draft: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.draft = draft.into();
        cx.emit(SessionEvent::Details);
        cx.notify();
    }

    /// The id of the provider that is asked: the one chosen for this conversation, or the default.
    /// Looks at the files with the keys, so views use what the hub knows instead.
    fn provider(&self) -> Option<String> {
        self.conversation.provider.clone().or_else(|| {
            let settings: AiSettings = self.services.settings.get();
            let chosen = settings.default_provider.trim();
            if !chosen.is_empty() {
                return Some(chosen.to_owned());
            }
            let registry = self.services.ai.registry().ok()?;
            let default = registry.default_provider().ok()?;
            Some(default.id().to_owned())
        })
    }

    /// Chooses who answers from now on. No model leaves it to the provider.
    pub fn choose(&mut self, provider: String, model: Option<String>, cx: &mut Context<Self>) {
        if self.unreadable {
            return;
        }
        self.conversation.provider = Some(provider);
        self.conversation.model = model.filter(|model| !model.trim().is_empty());
        self.save();
        cx.emit(SessionEvent::Details);
        cx.notify();
    }

    /// Changes the title. An empty one goes back to the first question.
    pub fn rename(&mut self, title: &str, cx: &mut Context<Self>) {
        if self.loading {
            self.renamed = Some(title.to_owned());
            return;
        }
        history::rename(&mut self.conversation, title);
        self.save();
        cx.emit(SessionEvent::Details);
        cx.notify();
    }

    /// Ends everything, because its file is about to be deleted.
    pub(super) fn delete(&mut self, cx: &mut Context<Self>) {
        self.deleted = true;
        self.live = None;
        cx.notify();
    }

    /// Asks something. False if there is nothing to ask, or an answer is still arriving.
    pub fn send(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        let text = text.trim();
        if text.is_empty() || self.live.is_some() || self.loading || self.unreadable {
            return false;
        }
        let from = self.conversation.turns.len();
        self.failure = None;
        self.draft = SharedString::default();
        self.conversation.push_user(text);
        self.start(cx);
        self.save();
        cx.emit(SessionEvent::Details);
        self.rows(from, from, cx);
        true
    }

    /// Asks the last question again. The answer it had stays until there is another one.
    pub fn retry(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(question) = self.last_question() else {
            return false;
        };
        self.end_live();
        self.failure = None;
        self.set_aside(question + 1);
        self.start(cx);
        if self.live.is_none() {
            self.put_back();
        }
        self.rows(question + 1, question + 1, cx);
        true
    }

    /// Replaces the last question and asks it.
    pub fn resend(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        let text = text.trim();
        let Some(question) = self.last_question().filter(|_| !text.is_empty()) else {
            return false;
        };
        self.end_live();
        self.failure = None;
        let first = self
            .conversation
            .turns
            .iter()
            .position(|turn| turn.message.role == Role::User)
            == Some(question);
        let mut untouched = Conversation::new();
        untouched.push_user(self.conversation.turns[question].message.content.clone());
        if first && untouched.title == self.conversation.title {
            // Nobody named it, so it is named after the question again.
            self.conversation.title.clear();
        }
        self.cut_after(question);
        self.conversation.push_user(text);
        self.draft = SharedString::default();
        self.start(cx);
        self.save();
        cx.emit(SessionEvent::Details);
        self.rows(question, question, cx);
        true
    }

    /// Ends the answer that is arriving, and keeps what there is of it.
    pub fn stop(&mut self, cx: &mut Context<Self>) -> bool {
        let row = self.conversation.turns.len();
        let Some(kept) = self.end_live() else {
            return false;
        };
        self.save();
        // The text that is on the screen stays there, unless an earlier answer comes back.
        self.rows(row, row + usize::from(kept), cx);
        true
    }

    /// Takes out what follows a question, to put it back if there is no new answer.
    fn set_aside(&mut self, turns: usize) {
        let taken = self.conversation.turns.split_off(turns);
        let notes = self.notes.extract_if(|turn, _| *turn >= turns).collect();
        self.replaced = (!taken.is_empty()).then_some(Replaced {
            turns: taken,
            notes,
        });
    }

    fn put_back(&mut self) {
        if let Some(replaced) = self.replaced.take() {
            self.conversation.turns.extend(replaced.turns);
            self.notes.extend(replaced.notes);
        }
    }

    fn cut_after(&mut self, turns: usize) {
        self.conversation.turns.truncate(turns);
        self.notes.retain(|turn, _| *turn < turns);
    }

    /// Ends the answer that is arriving. Says whether there was any text to keep.
    fn end_live(&mut self) -> Option<bool> {
        let live = self.live.take()?;
        live.handle.cancel();
        Some(self.keep(live, None, true, None))
    }

    /// Makes a turn of an answer, if it has any text. Else the earlier answer comes back.
    fn keep(
        &mut self,
        live: Live,
        model: Option<String>,
        stopped: bool,
        cut: Option<SharedString>,
    ) -> bool {
        if live.text.trim().is_empty() {
            self.put_back();
            return false;
        }
        self.replaced = None;
        let mut turn = Turn::new(Message::assistant(live.text));
        turn.thinking = live.thinking;
        turn.model = model;
        turn.usage = live.usage;
        let note = Note {
            tools: live.tools,
            stopped,
            cut,
        };
        if note != Note::default() {
            self.notes.insert(self.conversation.turns.len(), note);
        }
        self.conversation.push(turn);
        true
    }

    /// Keeps what arrived so far when the application ends.
    pub(super) fn close(&mut self) {
        if self.end_live().is_some() {
            self.save();
        }
    }

    /// Writes the file. Until there is another answer, that has the one that is asked for again.
    fn save(&self) {
        if self.deleted || self.loading || self.unreadable || self.conversation.turns.is_empty() {
            return;
        }
        let mut stored = self.conversation.clone();
        if let Some(replaced) = &self.replaced {
            stored.turns.extend_from_slice(&replaced.turns);
        }
        // Fails only if the thread is gone, which the hub has reported.
        let _ = self.files.send(Job::Save(Box::new(stored)));
    }

    fn rows(&self, from: usize, keep: usize, cx: &mut Context<Self>) {
        cx.emit(SessionEvent::Rows { from, keep });
        cx.notify();
    }

    /// The title of a provider.
    fn title_of(&self, provider: Option<&str>) -> SharedString {
        let Some(id) = provider else {
            return "The provider".into();
        };
        let settings: AiSettings = self.services.settings.get();
        settings
            .provider(id)
            .map_or_else(|| id.to_owned(), |config| config.title().to_owned())
            .into()
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        let provider = self.provider();
        let name = self.title_of(provider.as_deref());
        if self.conversation.provider.is_none() {
            // From now on it stays with this one, whatever becomes the default.
            self.conversation.provider.clone_from(&provider);
        }
        let request = self.conversation.request();
        let handle = match self.services.ai.chat(provider.as_deref(), request) {
            Ok(handle) => handle,
            Err(error) => {
                if matches!(error, AiServiceError::Ai(AiError::NotInstalled { .. })) {
                    // It may be there the next time.
                    self.services.ai.find_harnesses();
                }
                let problem = super::hub::service_problem(&self.services, &error);
                self.failure = Some(Failure::of_service(
                    &error,
                    problem,
                    provider.as_deref(),
                    &name,
                ));
                return;
            }
        };
        let events = handle.events().clone();
        let task = cx.spawn(async move |this, cx| {
            while let Ok(first) = events.recv_async().await {
                let mut batch = vec![first];
                batch.extend(events.try_iter().take(events.len()));
                // Fails when the conversation is closed.
                let Ok(true) = this.update(cx, |this, cx| this.receive(batch, cx)) else {
                    return;
                };
                cx.background_executor().timer(COLLECT).await;
            }
            let _ = this.update(cx, |this, cx| {
                this.finish(
                    Err(AiError::Protocol("it ended without an answer".into())),
                    cx,
                );
            });
        });
        self.live = Some(Live {
            handle,
            provider: name,
            text: String::new(),
            thinking: String::new(),
            tools: Vec::new(),
            usage: None,
            since: Instant::now(),
            _events: task,
        });
    }

    /// Takes in what arrived. False once the answer has ended.
    fn receive(&mut self, batch: Vec<ChatEvent>, cx: &mut Context<Self>) -> bool {
        let Some(live) = &mut self.live else {
            return false;
        };
        let (mut text, mut thinking, mut tools) = (String::new(), String::new(), false);
        let mut end = None;
        for event in batch {
            match event {
                ChatEvent::TextDelta(delta) => text.push_str(&delta),
                ChatEvent::ThinkingDelta(delta) => thinking.push_str(&delta),
                ChatEvent::ToolActivity(activity) => {
                    note_tool(&mut live.tools, activity);
                    tools = true;
                }
                ChatEvent::Usage(usage) => live.usage = Some(usage),
                ChatEvent::Done(completion) => end = Some(Ok(completion)),
                ChatEvent::Error(error) => end = Some(Err(error)),
            }
        }
        if live.text.is_empty() {
            // Blank lines before the answer are of no use.
            text = text.trim_start().to_owned();
        }
        live.text.push_str(&text);
        live.thinking.push_str(&thinking);
        if !thinking.is_empty() {
            cx.emit(SessionEvent::Thinking);
        }
        if tools {
            cx.emit(SessionEvent::Tools);
        }
        if !text.is_empty() {
            let row = self.conversation.turns.len();
            cx.emit(SessionEvent::Text { row, added: text });
        }
        match end {
            Some(end) => {
                self.finish(end, cx);
                false
            }
            None => true,
        }
    }

    fn finish(&mut self, end: Result<Completion, AiError>, cx: &mut Context<Self>) {
        let Some(mut live) = self.live.take() else {
            return;
        };
        for tool in &mut live.tools {
            if tool.status == ToolStatus::Started {
                tool.status = ToolStatus::Finished;
            }
        }
        let row = self.conversation.turns.len();
        let name = live.provider.clone();
        let provider = self.conversation.provider.clone();
        let kept = match end {
            Ok(completion) => {
                let cut = match completion.stop {
                    StopReason::EndTurn => None,
                    StopReason::MaxTokens => Some("The answer reached the length limit.".into()),
                    StopReason::Refusal(reason) => Some(match reason {
                        Some(reason) => format!("The model declined to go on: {reason}").into(),
                        None => "The model declined to go on.".into(),
                    }),
                    StopReason::Other(reason) => {
                        Some(format!("The answer ended early: {reason}").into())
                    }
                };
                let why = cut.clone();
                let kept = self.keep(live, completion.model, false, cut);
                if !kept {
                    self.failure = Some(Failure::new(
                        format!("{name} gave no answer"),
                        why.unwrap_or_else(|| "It ended without any text.".into()),
                        vec![Fix::Retry],
                    ));
                }
                kept
            }
            // The application is quitting, or somebody else ended it.
            Err(AiError::Cancelled) => self.keep(live, None, true, None),
            Err(error) => {
                let kept = self.keep(
                    live,
                    None,
                    false,
                    Some("The answer is not complete.".into()),
                );
                self.failure = Some(Failure::of(&error, provider.as_deref(), &name));
                kept
            }
        };
        self.save();
        self.rows(row, row + usize::from(kept), cx);
    }
}

fn note_tool(tools: &mut Vec<Tool>, activity: ToolActivity) {
    let known = tools
        .iter_mut()
        .rev()
        .find(|tool| !activity.id.is_empty() && tool.id == activity.id);
    match known {
        Some(tool) => {
            tool.status = activity.status;
            if !activity.name.is_empty() {
                tool.name = activity.name;
            }
            if !activity.detail.is_empty() {
                tool.detail = activity.detail;
            }
        }
        None => tools.push(Tool {
            id: activity.id,
            name: activity.name,
            detail: activity.detail,
            status: activity.status,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_end_of_a_tool_joins_its_start() {
        let activity = |name: &str, detail: &str, status| ToolActivity {
            id: "1".into(),
            name: name.into(),
            detail: detail.into(),
            status,
        };
        let mut tools = Vec::new();
        note_tool(&mut tools, activity("Read", "a.txt", ToolStatus::Started));
        note_tool(&mut tools, activity("", "", ToolStatus::Failed));
        assert_eq!(tools.len(), 1);
        assert_eq!(
            (
                tools[0].name.as_str(),
                tools[0].detail.as_str(),
                tools[0].status
            ),
            ("Read", "a.txt", ToolStatus::Failed)
        );
    }
}
