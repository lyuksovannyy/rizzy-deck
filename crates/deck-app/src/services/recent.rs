//! The files that were opened in the viewer, so that they are found again: on the page Media and in the palette.
//!
//! They are in `recent-files.json` in the state folder, unless the user does not want that; see [`ViewerSettings`].
//! The names of files are never logged, and the palette does not keep them either.

use super::Lifecycle;
use super::diagnostics::{Diagnostic, Diagnostics};
use super::state::{ServiceError, ServiceId, Slot, lock};
use crate::bridge;
use crate::cli::SentPath;
use crate::commands::OPEN_FILE;
use deck_core::bus::Bus;
use deck_core::command::Invocation;
use deck_core::flume::{self, Receiver, Sender};
use deck_core::fs;
use deck_core::paths::Paths;
use deck_core::serde_json::json;
use deck_core::settings::{Section, SettingDescriptor, SettingKind, SettingsStore};
use deck_media::write::SaveChoice;
use deck_media::{Kind, RecentFile, RecentFiles};
use deck_palette::item::Section as Group;
use deck_palette::matching::Field;
use deck_palette::{Accessory, Action, Icon, Item, ItemAction, Provider, Query, Sink};
use gpui_kit::App;
use serde::{Deserialize, Serialize};
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How long to wait for more changes before the file is written.
const SAVE_DELAY: Duration = Duration::from_secs(1);
/// The name of the file in the state folder.
const FILE: &str = "recent-files.json";
/// The id of [`ViewerSettings::remember_files`].
pub const REMEMBER_FILES: &str = "viewer.remember_files";

/// The section "viewer" of the settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewerSettings {
    /// Whether the files that were opened are listed. Without it the list is deleted.
    pub remember_files: bool,
    /// How a picture was saved last with "Save as".
    pub save_as: SaveChoice,
}

impl Default for ViewerSettings {
    fn default() -> Self {
        Self {
            remember_files: true,
            save_as: SaveChoice::default(),
        }
    }
}

impl Section for ViewerSettings {
    const NAME: &'static str = "viewer";

    fn descriptors() -> Vec<SettingDescriptor> {
        vec![
            SettingDescriptor::new(
                Self::NAME,
                "remember_files",
                "Remember opened files",
                SettingKind::Toggle,
            )
            .with_description(
                "Lists the last 50 pictures, videos and sounds on the page Media and finds them in \
                 the palette. Turning it off deletes the list, not the files.",
            )
            .with_keywords(["recent", "history", "privacy", "pictures", "media"]),
        ]
    }
}

/// What a kind of files is called in a list.
pub(crate) const fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Picture => "Picture",
        Kind::Animation => "Animation",
        Kind::Video => "Video",
        Kind::Sound => "Sound",
    }
}

/// The Lucide icon of a kind of files.
pub(crate) const fn kind_icon(kind: Kind) -> &'static str {
    match kind {
        Kind::Picture => "image",
        Kind::Animation => "images",
        Kind::Video => "film",
        Kind::Sound => "music",
    }
}

/// The name of a file for the user.
pub(crate) fn name_of(file: &Path) -> String {
    let name = file.file_name().unwrap_or(file.as_os_str());
    name.to_string_lossy().into_owned()
}

/// The folder of a file for the user, from their own one if it is in there.
pub(crate) fn folder_of(file: &Path) -> String {
    let folder = file.parent().unwrap_or(file);
    let home = std::env::home_dir().filter(|home| home.parent().is_some());
    match home.and_then(|home| folder.strip_prefix(home).ok().map(Path::to_owned)) {
        Some(inside) if inside.as_os_str().is_empty() => "~".to_owned(),
        Some(inside) => Path::new("~").join(inside).display().to_string(),
        None => folder.display().to_string(),
    }
}

struct Inner {
    files: Mutex<RecentFiles>,
    slot: Slot<Sender<()>>,
    changes: Bus<()>,
    settings: SettingsStore,
    diagnostics: Diagnostics,
}

/// The files that were opened last. Clones share it; any thread may use it.
///
/// It works before it is started, and then forgets everything at the end.
#[derive(Clone)]
pub struct Recent(Arc<Inner>);

impl Recent {
    pub(super) fn new(
        settings: &SettingsStore,
        diagnostics: &Diagnostics,
        states: &Bus<ServiceId>,
    ) -> Self {
        Self(Arc::new(Inner {
            files: Mutex::default(),
            slot: Slot::new(ServiceId::Files, states.clone()),
            changes: Bus::new(),
            settings: settings.clone(),
            diagnostics: diagnostics.clone(),
        }))
    }

    /// Whether the user wants the list.
    pub fn is_on(&self) -> bool {
        (self.0.settings).get::<ViewerSettings>().remember_files
    }

    /// Deletes the list as soon as the user does not want it any more.
    pub(super) fn follow_settings(&self, cx: &App) {
        let this = self.clone();
        bridge::deliver_to_app(self.0.settings.subscribe(), cx, move |changes, _| {
            if changes.iter().any(|it| it.section == ViewerSettings::NAME) {
                if !this.is_on() {
                    *lock(&this.0.files) = RecentFiles::default();
                }
                this.changed();
            }
        })
        .detach();
    }

    /// Reads what was opened in earlier runs, and saves what is opened from now on.
    pub(super) fn start(&self, paths: &Paths, lifecycle: &Lifecycle) {
        let inner = &self.0;
        inner.slot.starting();
        let path = paths.state_dir.join(FILE);
        let lost = "The list of recent files starts empty";
        // What is there and cannot be read must not be overwritten.
        let mut may_write = true;
        if self.is_on() {
            match fs::load_json_or_set_aside::<RecentFiles>(&path) {
                Ok(loaded) => {
                    let (older, aside) = loaded.or_default();
                    // One may have been opened already.
                    lock(&inner.files).add_older(older);
                    if let Some(aside) = aside {
                        let problem = Diagnostic::set_aside(ServiceId::Files, &aside, lost);
                        inner.diagnostics.report(problem);
                    }
                }
                Err(error) => {
                    let problem =
                        Diagnostic::stuck_file(ServiceId::Files, &path, &error.to_string(), lost);
                    inner.diagnostics.report(problem);
                    may_write = false;
                }
            }
        }
        inner.changes.publish(());

        let (wake, woken) = flume::unbounded::<()>();
        // For what was opened or changed until now, as a list that was turned off meanwhile.
        let _ = wake.send(());
        let this = self.clone();
        let worker = std::thread::Builder::new()
            .name("recent files".into())
            .spawn(move || this.save_changes(&woken, &path, may_write));
        if !inner.slot.ready(wake) {
            return;
        }
        let this = self.clone();
        lifecycle.on_stop(ServiceId::Files, super::STOP_LIMIT, move || {
            // The worker writes what is left once nobody can wake it any more.
            drop(this.0.slot.stop());
            if let Ok(worker) = worker
                && worker.join().is_err()
            {
                log::error!("the thread that saves the recent files panicked");
            }
        });
    }

    fn save_changes(&self, woken: &Receiver<()>, path: &PathBuf, may_write: bool) {
        while woken.recv().is_ok() {
            // Several changes in a row are one.
            while woken.recv_timeout(SAVE_DELAY).is_ok() {}
            let files = lock(&self.0.files).clone();
            let done = if !self.is_on() || (files.is_empty() && may_write) {
                match std::fs::remove_file(path) {
                    Err(error) if error.kind() != ErrorKind::NotFound => {
                        Err(format!("The list of recent files is not deleted: {error}"))
                    }
                    _ => Ok(()),
                }
            } else if may_write {
                fs::save_json(path, &files)
                    .map_err(|error| format!("Opened files are not remembered: {error}"))
            } else {
                continue;
            };
            match done {
                Ok(()) => self.0.diagnostics.clear(ServiceId::Files, "save"),
                Err(problem) => {
                    let problem = Diagnostic::warning(ServiceId::Files, "save", problem);
                    self.0.diagnostics.report(problem);
                }
            }
        }
    }

    /// Whether the files are remembered in the next run.
    pub fn status(&self) -> Result<(), ServiceError> {
        self.0.slot.get().map(drop)
    }

    /// The files, the last one first.
    pub fn list(&self) -> Vec<RecentFile> {
        lock(&self.0.files).list().to_vec()
    }

    /// Remembers that a file was opened now, if the user wants that.
    pub fn add(&self, path: PathBuf, kind: Kind) {
        if !self.is_on() {
            return;
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let opened = now.unwrap_or_default().as_millis();
        lock(&self.0.files).add(RecentFile {
            path,
            kind,
            opened_unix_ms: opened.try_into().unwrap_or(u64::MAX),
        });
        self.changed();
    }

    /// Takes a file off the list. The file itself stays.
    pub fn remove(&self, path: &Path) {
        let was_there = lock(&self.0.files).remove(path);
        if was_there {
            self.changed();
        }
    }

    fn changed(&self) {
        if let Ok(wake) = self.0.slot.get() {
            // Fails when the service has ended meanwhile.
            let _ = wake.send(());
        }
        self.0.changes.publish(());
    }

    /// The list is another one, or the user does not want it any more.
    pub fn subscribe(&self) -> Receiver<()> {
        self.0.changes.subscribe()
    }
}

/// Finds the files again in the palette. There is nothing before something is typed.
pub(super) struct RecentFilesProvider(pub Recent);

impl Provider for RecentFilesProvider {
    fn id(&self) -> &str {
        "recent_files"
    }

    fn title(&self) -> &str {
        "Recent Files"
    }

    fn query(&self, query: &Query, sink: &mut Sink) {
        if query.text().is_empty() || !self.0.is_on() {
            return;
        }
        for file in self.0.list() {
            // The usage file of the palette and the log have ids, and they are not to have the path.
            let mut hasher = DefaultHasher::new();
            file.path.hash(&mut hasher);
            let id = format!("file:{:016x}", hasher.finish());
            // Only the last folder: the others are the same for most of the files.
            let folder = file.path.parent().map(name_of).unwrap_or_default();
            let name = name_of(&file.path);
            let Some(matched) = query.match_item(&id, &name, &[Field::new(&folder, 0.6)]) else {
                continue;
            };
            let args = json!({ "path": SentPath(file.path.clone()) });
            let open = Action::Invoke(Invocation::with_args(OPEN_FILE, args));
            let path = file.path.display().to_string();
            let group = Group::Custom("Recent Files".to_owned());
            let row = Item::new(id, name, group, ItemAction::new("Open File", open))
                .with_subtitle(folder_of(&file.path))
                .with_icon(Icon::symbol(kind_icon(file.kind)))
                .with_accessory(Accessory::Text(kind_name(file.kind).to_owned()))
                .with_action(ItemAction::new(
                    "Show in Folder",
                    Action::RevealPath(file.path),
                ))
                .with_action(ItemAction::new("Copy Path", Action::CopyText(path)))
                .untracked()
                .with_match(matched);
            sink.push(row);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::assert_icon_exists;
    use crate::services::headless::Headless;

    fn paths(recent: &Recent) -> Vec<PathBuf> {
        recent.list().into_iter().map(|file| file.path).collect()
    }

    #[test]
    fn files_are_there_in_the_next_run_until_they_are_not_wanted() {
        let folder = tempfile::tempdir().unwrap();
        let file = Paths::with_root(folder.path()).state_dir.join(FILE);
        let app = Headless::start(folder.path()).unwrap();
        let recent = app.services.recent.clone();
        assert_eq!(recent.status(), Ok(()));
        recent.add("/films/a.mkv".into(), Kind::Video);
        recent.add("/films/b.png".into(), Kind::Picture);
        recent.add("/films/c.png".into(), Kind::Picture);
        recent.remove(Path::new("/films/b.png"));
        drop(app);
        assert!(file.exists());
        let app = Headless::start(folder.path()).unwrap();
        let recent = app.services.recent.clone();
        let expected = ["/films/c.png", "/films/a.mkv"].map(PathBuf::from);
        assert_eq!(paths(&recent), expected);
        // Turned off, also by somebody who edits the settings while nothing runs.
        app.services
            .settings
            .set_value(REMEMBER_FILES, false)
            .unwrap();
        app.services.save_settings();
        drop(app);
        let app = Headless::start(folder.path()).unwrap();
        let recent = app.services.recent.clone();
        recent.add("/films/a.mkv".into(), Kind::Video);
        assert!(recent.list().is_empty());
        drop(app);
        assert!(!file.exists(), "the list is deleted");
    }

    #[test]
    fn a_damaged_list_is_kept() {
        let folder = tempfile::tempdir().unwrap();
        let paths = Paths::with_root(folder.path());
        paths.create_all().unwrap();
        std::fs::write(paths.state_dir.join(FILE), "{ no").unwrap();
        let app = Headless::start(folder.path()).unwrap();
        assert!(app.services.recent.list().is_empty());
        assert_eq!(app.services.diagnostics.of(ServiceId::Files).len(), 1);
        let kept = std::fs::read_dir(&paths.state_dir).unwrap().flatten();
        let is_kept = |file: std::fs::DirEntry| {
            std::fs::read_to_string(file.path()).is_ok_and(|text| text == "{ no")
        };
        assert!(kept.into_iter().any(is_kept));
    }

    #[test]
    fn the_palette_finds_them_by_name_and_folder() {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        let services = &app.services;
        let lake = PathBuf::from("/trips/norway/Lake at noon.png");
        services.recent.add(lake.clone(), Kind::Picture);
        (services.recent).add("/trips/peru/Llama.mkv".into(), Kind::Video);
        let engine = services.finder.engine();
        let found = |text: &str| {
            let rows = engine.query(text).items.into_iter();
            let own = rows.filter(|row| row.id.starts_with("file:"));
            own.collect::<Vec<_>>()
        };
        for text in ["lake", "noon", "norway"] {
            let rows = found(text);
            assert_eq!(rows.len(), 1, "{text}");
            assert_eq!(rows[0].title, "Lake at noon.png");
        }
        assert!(found("trips").is_empty(), "most files have that");
        assert!(found("").is_empty());
        let row = &found("lake")[0];
        assert!(!row.tracked && !format!("{row:?}").contains("Lake"));
        let Action::Invoke(invocation) = &row.primary.action else {
            panic!("{:?}", row.primary);
        };
        assert_eq!(invocation.args, json!({ "path": SentPath(lake) }));
        services.settings.set_value(REMEMBER_FILES, false).unwrap();
        assert!(found("lake").is_empty());
    }

    #[test]
    fn a_folder_is_named_from_the_one_of_the_user() {
        let home = std::env::home_dir().unwrap();
        assert_eq!(folder_of(&home.join("a.png")), "~");
        let inside = Path::new("~").join("trips").display().to_string();
        assert_eq!(folder_of(&home.join("trips/a.png")), inside);
        for kind in [Kind::Picture, Kind::Animation, Kind::Video, Kind::Sound] {
            assert_icon_exists(kind_icon(kind));
        }
    }
}
