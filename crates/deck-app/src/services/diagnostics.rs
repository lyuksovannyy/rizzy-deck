//! What does not work on this computer, and how to fix it.

use super::state::{ServiceError, ServiceId, lock};
use deck_core::bus::Bus;
use deck_core::flume::Receiver;
use deck_core::fs::SetAside;
use deck_core::text::sentence;
use std::path::Path;
use std::sync::{Arc, Mutex};

/// How bad a [`Diagnostic`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// Worth knowing; everything works.
    Info,
    /// A part of the service does not work.
    Warning,
    /// The service does not work.
    Error,
}

/// One thing that is wrong with a service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    /// Which service.
    pub service: ServiceId,
    /// Tells the problems of one service apart: a new report with the same key replaces the old.
    pub key: String,
    /// How bad it is.
    pub severity: Severity,
    /// What is missing or wrong, for the user.
    pub problem: String,
    /// How to fix it, for the user. May hold commands to copy.
    pub fix: Option<String>,
}

impl Diagnostic {
    /// A problem of a service that works otherwise.
    pub fn warning(service: ServiceId, key: impl Into<String>, problem: impl Into<String>) -> Self {
        Self {
            service,
            key: key.into(),
            severity: Severity::Warning,
            problem: sentence(&problem.into()),
            fix: None,
        }
    }

    /// A damaged file was set aside, and what it had starts over: `lost` says what, such as "The
    /// settings are back to the defaults".
    pub fn set_aside(service: ServiceId, file: &SetAside, lost: &str) -> Self {
        let key = format!("{SET_ASIDE}{}", file.kept.display());
        let problem = format!("{} {}", sentence(lost), sentence(&file.reason));
        Self::warning(service, key, problem).with_fix(format!(
            "Your old file is still there. To use it again, correct {} and give it the name {}, \
             then start Rizzy Deck again.",
            file.kept.display(),
            file.file.file_name().unwrap_or_default().to_string_lossy(),
        ))
    }

    /// A damaged file could not even be renamed. `lost` is as for [`Self::set_aside`].
    pub fn stuck_file(service: ServiceId, file: &Path, reason: &str, lost: &str) -> Self {
        let key = format!("{STUCK_FILE}{}", file.display());
        let problem = format!(
            "{} {} The file could not be renamed either, so changes are not saved.",
            sentence(lost),
            sentence(reason),
        );
        Self::warning(service, key, problem).with_fix(format!(
            "Correct or move {}, then start Rizzy Deck again.",
            file.display()
        ))
    }

    /// The old file, if the problem is [one of those](Self::set_aside).
    pub fn kept_file(&self) -> Option<&Path> {
        self.key.strip_prefix(SET_ASIDE).map(Path::new)
    }

    /// The damaged file, if the problem is one, whether or not it could be renamed.
    pub fn damaged_file(&self) -> Option<&Path> {
        let stuck = || self.key.strip_prefix(STUCK_FILE).map(Path::new);
        self.kept_file().or_else(stuck)
    }

    /// Says how to fix it.
    pub fn with_fix(mut self, fix: impl Into<String>) -> Self {
        self.fix = Some(fix.into());
        self
    }
}

/// How the keys of [`Diagnostic::set_aside`] start.
const SET_ASIDE: &str = "set-aside:";
/// How the keys of [`Diagnostic::stuck_file`] start.
const STUCK_FILE: &str = "stuck-file:";
/// The key of the diagnostic that says why a service did not start.
const START: &str = "start";

/// The list of [`Diagnostic`]s that apply now. Clones share it; any thread may use it.
#[derive(Clone, Default)]
pub struct Diagnostics {
    list: Arc<Mutex<Vec<Diagnostic>>>,
    changes: Bus<()>,
}

impl Diagnostics {
    /// Keeps a file that is no use under another name, because the next save would replace it, and
    /// tells the user. `lost` is as for [`Diagnostic::set_aside`]. False if it could not be renamed;
    /// then nothing may be saved there.
    pub(crate) fn keep_damaged(
        &self,
        service: ServiceId,
        file: &Path,
        reason: &dyn std::fmt::Display,
        lost: &str,
    ) -> bool {
        match deck_core::fs::set_aside(file, reason) {
            Ok(aside) => {
                self.report(Diagnostic::set_aside(service, &aside, lost));
                true
            }
            Err(error) => {
                log::error!("cannot rename {}: {error}", file.display());
                let reason = reason.to_string();
                self.report(Diagnostic::stuck_file(service, file, &reason, lost));
                false
            }
        }
    }

    /// Adds a problem, or replaces the one with the same service and key.
    pub fn report(&self, diagnostic: Diagnostic) {
        {
            let mut list = lock(&self.list);
            let same =
                |old: &Diagnostic| old.service == diagnostic.service && old.key == diagnostic.key;
            match list.iter_mut().find(|old| same(old)) {
                Some(old) if *old == diagnostic => return,
                Some(old) => *old = diagnostic.clone(),
                None => list.push(diagnostic.clone()),
            }
            list.sort_by(|a, b| b.severity.cmp(&a.severity).then(a.service.cmp(&b.service)));
        }
        match diagnostic.severity {
            Severity::Info => log::info!("{}: {}", diagnostic.service, diagnostic.problem),
            _ => log::warn!("{}: {}", diagnostic.service, diagnostic.problem),
        }
        self.changes.publish(());
    }

    /// Reports why a service does not run. Being switched off or on its way is no problem.
    pub fn report_failure(&self, error: &ServiceError) {
        if let ServiceError::Unavailable {
            service,
            problem,
            fix,
        } = error
        {
            self.report(Diagnostic {
                service: *service,
                key: START.to_owned(),
                severity: Severity::Error,
                problem: problem.clone(),
                fix: fix.clone(),
            });
        }
    }

    /// Takes back the problem with this key.
    pub fn clear(&self, service: ServiceId, key: &str) {
        self.retain(|old| old.service != service || old.key != key);
    }

    /// Takes back the reason that a service did not start.
    pub fn clear_failure(&self, service: ServiceId) {
        self.clear(service, START);
    }

    /// Replaces the problems of a service whose keys start with `prefix`.
    pub fn replace(&self, service: ServiceId, prefix: &str, new: Vec<Diagnostic>) {
        self.retain(|old| {
            old.service != service
                || !old.key.starts_with(prefix)
                || new.iter().any(|new| new.key == old.key)
        });
        for diagnostic in new {
            self.report(diagnostic);
        }
    }

    fn retain(&self, keep: impl Fn(&Diagnostic) -> bool) {
        let changed = {
            let mut list = lock(&self.list);
            let before = list.len();
            list.retain(keep);
            list.len() != before
        };
        if changed {
            self.changes.publish(());
        }
    }

    /// Everything that is wrong now, the worst first.
    pub fn list(&self) -> Vec<Diagnostic> {
        lock(&self.list).clone()
    }

    /// The problems of one service.
    pub fn of(&self, service: ServiceId) -> Vec<Diagnostic> {
        let list = lock(&self.list);
        list.iter()
            .filter(|diagnostic| diagnostic.service == service)
            .cloned()
            .collect()
    }

    /// A message after every change of [`Self::list`].
    pub fn subscribe(&self) -> Receiver<()> {
        self.changes.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_problem_is_listed_once_and_can_be_taken_back() {
        let diagnostics = Diagnostics::default();
        let changes = diagnostics.subscribe();
        let warning = Diagnostic::warning(ServiceId::Audio, "device", "the headset is missing");
        diagnostics.report(warning.clone());
        diagnostics.report(warning);
        assert_eq!(changes.try_iter().count(), 1);

        let error = ServiceError::unavailable(ServiceId::Shortcuts, "no portal");
        diagnostics.report_failure(&error);
        diagnostics.report_failure(&ServiceError::Off(ServiceId::Ai));
        let list = diagnostics.list();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].service, ServiceId::Shortcuts, "errors come first");
        assert_eq!(list[1].problem, "The headset is missing.");

        diagnostics.clear_failure(ServiceId::Shortcuts);
        diagnostics.replace(ServiceId::Audio, "dev", Vec::new());
        assert!(diagnostics.list().is_empty());
    }

    #[test]
    fn a_damaged_file_is_kept_each_time() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("mixer.json");
        let diagnostics = Diagnostics::default();
        for text in ["{", "["] {
            std::fs::write(&file, text).unwrap();
            assert!(diagnostics.keep_damaged(ServiceId::Audio, &file, &"no end", "It is new"));
            assert!(!file.exists());
        }
        let list = diagnostics.list();
        let kept = list.iter().map(|problem| problem.kept_file().unwrap());
        let mut kept: Vec<_> = kept.map(|kept| std::fs::read(kept).unwrap()).collect();
        kept.sort();
        assert_eq!(kept, [b"[", b"{"], "the second did not replace the first");

        // There is nothing to rename.
        assert!(!diagnostics.keep_damaged(ServiceId::Audio, &file, &"no end", "It is new"));
        let list = diagnostics.list();
        assert!(
            list.iter()
                .any(|problem| problem.problem.contains("not saved"))
        );
    }
}
