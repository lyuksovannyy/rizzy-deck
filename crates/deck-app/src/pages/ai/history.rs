//! The files of the conversations, on a thread of their own.
//!
//! One thread does everything in the order it was asked for, so that a conversation deleted right
//! after an answer was saved stays deleted.

use deck_ai::{Conversation, ConversationId, ConversationStore, ConversationSummary};
use deck_core::flume::{self, Receiver, Sender};
use std::time::Duration;

/// Something to do with the files.
pub enum Job {
    /// Lists the conversations.
    List,
    /// Reads one.
    Load(ConversationId),
    /// Writes one.
    Save(Box<Conversation>),
    /// Gives one that is not open another title.
    Rename(ConversationId, String),
    /// Removes one for good.
    Delete(ConversationId),
    /// Says when everything before this is done.
    Flush(Sender<()>),
}

/// What came of a [`Job`]. The errors are texts for the user.
pub enum Done {
    /// The conversations, the latest first.
    Listed(Result<Vec<ConversationSummary>, String>),
    /// A conversation was read.
    Loaded(ConversationId, Result<Box<Conversation>, String>),
    /// A conversation is on the disk like this now.
    Saved(ConversationSummary),
    /// A conversation could not be written.
    NotSaved(String),
    /// A conversation could not be removed.
    NotDeleted(String),
}

/// Starts the thread, for the jobs that wait and those that come. It ends when nobody can send any
/// more of them.
pub fn start(
    store: ConversationStore,
    work: Receiver<Job>,
    report: Sender<Done>,
) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("ai history".into())
        .spawn(move || {
            for job in work {
                if let Some(result) = run(&store, job) {
                    // Nobody listens while the application quits, but the files still count.
                    let _ = report.send(result);
                }
            }
        })?;
    Ok(())
}

/// Waits until everything asked for so far is on the disk.
pub fn flush(jobs: &Sender<Job>, limit: Duration) {
    let (done, wait) = flume::bounded(1);
    if jobs.send(Job::Flush(done)).is_ok() && wait.recv_timeout(limit).is_err() {
        log::warn!("the conversations were not written in time");
    }
}

/// A conversation as the list shows it.
pub fn summary(conversation: &Conversation) -> ConversationSummary {
    ConversationSummary {
        id: conversation.id.clone(),
        title: conversation.title.clone(),
        created_ms: conversation.created_ms,
        updated_ms: conversation.updated_ms,
        messages: conversation.turns.len(),
    }
}

/// Changes the title. The conversation keeps its place in the list, which goes by the last message.
pub fn rename(conversation: &mut Conversation, title: &str) {
    let updated = conversation.updated_ms;
    conversation.rename(title);
    conversation.updated_ms = updated;
}

fn save(store: &ConversationStore, conversation: &Conversation) -> Done {
    match store.save(conversation) {
        Ok(()) => Done::Saved(summary(conversation)),
        Err(error) => Done::NotSaved(error.to_string()),
    }
}

fn run(store: &ConversationStore, job: Job) -> Option<Done> {
    Some(match job {
        Job::List => Done::Listed(store.list().map_err(|error| error.to_string())),
        Job::Load(id) => {
            let loaded = store.load(&id);
            Done::Loaded(id, loaded.map(Box::new).map_err(|error| error.to_string()))
        }
        Job::Save(conversation) => save(store, &conversation),
        Job::Rename(id, title) => match store.load(&id) {
            Ok(mut conversation) => {
                rename(&mut conversation, &title);
                save(store, &conversation)
            }
            Err(error) => Done::NotSaved(error.to_string()),
        },
        Job::Delete(id) => match store.delete(&id) {
            Ok(_) => return None,
            Err(error) => Done::NotDeleted(error.to_string()),
        },
        Job::Flush(done) => {
            let _ = done.send(());
            return None;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_core::paths::Paths;

    #[test]
    fn jobs_run_in_order() {
        let folder = tempfile::tempdir().unwrap();
        let store = ConversationStore::new(&Paths::with_root(folder.path()));
        let (jobs, work) = flume::unbounded();
        let (report, done) = flume::unbounded();
        start(store, work, report).unwrap();
        let mut kept = Conversation::new();
        kept.push_user("Why is the sky blue?");
        let mut gone = Conversation::new();
        gone.push_user("Never mind");
        let updated = kept.updated_ms;
        for job in [
            Job::Save(Box::new(kept.clone())),
            Job::Save(Box::new(gone.clone())),
            Job::Rename(kept.id.clone(), "Sky".into()),
            Job::Delete(gone.id.clone()),
            Job::List,
        ] {
            jobs.send(job).unwrap();
        }
        flush(&jobs, Duration::from_secs(20));
        let Some(Done::Listed(Ok(list))) = done.drain().last() else {
            panic!("no list");
        };
        assert_eq!(list.len(), 1);
        assert_eq!(
            (list[0].title.as_str(), list[0].updated_ms),
            ("Sky", updated)
        );
    }
}
