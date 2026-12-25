//! Native Shell extensions: one host for the application, and what extensions want from it.

use super::diagnostics::{Diagnostic, Diagnostics};
use super::state::{ServiceError, ServiceId, Slot, lock};
use super::{Input, Lifecycle, Notifier, Request, STOP_LIMIT};
use deck_core::bus::Bus;
use deck_core::command::{CommandId, CommandRegistry};
use deck_core::flume::{self, Receiver, Selector, Sender};
use deck_core::fuzzy::FuzzyMatcher;
use deck_core::paths::Paths;
use deck_ext::api::PaletteRow;
use deck_ext::manifest::{CommandAction, Manifest, RowAction};
use deck_ext::{
    BuiltIn, ExtError, ExtensionHost, ExtensionRow, ExtensionState, HostEvent, HostTheme,
    SurfaceKind, Target,
};
use deck_palette::matching::Field;
use deck_palette::open::Opener;
use deck_palette::{Action, Icon, Item, ItemAction, Query, StreamProvider, StreamSink, item};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

/// How often a query of the palette looks whether it is still wanted while extensions think.
const LOOK: Duration = Duration::from_millis(50);
/// An extension that answers later than this is not waited for.
const PATIENCE: Duration = Duration::from_secs(3);
/// How a row fits that an extension made for the query.
const ANSWER_SCORE: f64 = 70.0;
/// How a row fits that was found by a keyword.
const KEYWORD_SCORE: f64 = 45.0;

/// What starts the ids of the palette rows of extensions.
pub(crate) const ROW_PREFIX: &str = "extension:";

struct Inner {
    slot: Slot<ExtensionHost>,
    diagnostics: Diagnostics,
    requests: Sender<Request>,
    /// The page that an extension asked to be shown.
    pending: Mutex<Option<Target>>,
    pages: Bus<()>,
    theme: Mutex<Option<HostTheme>>,
    /// The rows of the last query, by the id of their item.
    rows: Mutex<HashMap<String, ExtensionRow>>,
}

/// The extension service. Clones share it; any thread may use it.
#[derive(Clone)]
pub struct Extensions(Arc<Inner>);

impl Extensions {
    pub(super) fn new(
        diagnostics: &Diagnostics,
        requests: Sender<Request>,
        states: &Bus<ServiceId>,
    ) -> Self {
        Self(Arc::new(Inner {
            slot: Slot::new(ServiceId::Extensions, states.clone()),
            diagnostics: diagnostics.clone(),
            requests,
            pending: Mutex::default(),
            pages: Bus::new(),
            theme: Mutex::default(),
            rows: Mutex::default(),
        }))
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "called once, by the start of the services"
    )]
    pub(super) fn start(
        &self,
        paths: &Paths,
        commands: &CommandRegistry,
        builtins: &[BuiltIn],
        input: &Input,
        opener: Arc<dyn Opener>,
        notifier: &Notifier,
        lifecycle: &Lifecycle,
    ) {
        self.0.slot.starting();
        let host = match ExtensionHost::new(paths, commands.clone(), builtins) {
            Ok(host) => host,
            Err(error) => {
                let error = explain(paths, &error);
                self.0.diagnostics.report_failure(&error);
                self.0.slot.failed(error);
                return;
            }
        };
        if let Some(theme) = lock(&self.0.theme).clone() {
            host.set_theme(theme);
        }
        let events = host.events();
        let changes = host.changes();
        self.check(&host);
        let (quit, ended) = flume::bounded::<()>(0);
        let (this, input, notifier) = (self.clone(), input.clone(), notifier.clone());
        let watched = host.clone();
        let worker = std::thread::Builder::new()
            .name("extension events".into())
            .spawn(move || {
                enum Next {
                    Event(HostEvent),
                    Changed,
                    End,
                }
                loop {
                    let next = Selector::new()
                        .recv(&ended, |_| Next::End)
                        .recv(&events, |event| event.map_or(Next::End, Next::Event))
                        .recv(&changes, |change| {
                            change.map_or(Next::End, |()| Next::Changed)
                        })
                        .wait();
                    match next {
                        Next::Event(event) => {
                            this.carry_out(event, &watched, &input, &*opener, &notifier);
                        }
                        Next::Changed => this.check(&watched),
                        Next::End => break,
                    }
                }
            });
        let this = self.clone();
        lifecycle.on_stop(ServiceId::Extensions, STOP_LIMIT, move || {
            // Views may hold the host for a moment longer; their extensions end with them. What
            // the user changed must not depend on that.
            if let Ok(host) = this.host() {
                host.save_settings();
            }
            this.0.slot.stop();
            drop(quit);
            if let Ok(worker) = worker
                && worker.join().is_err()
            {
                log::error!("the thread for events of extensions panicked");
            }
        });
        let _ = self.0.slot.ready(host);
    }

    /// Lists the extensions that cannot run.
    fn check(&self, host: &ExtensionHost) {
        let broken = host.extensions().into_iter().filter_map(|info| {
            let ExtensionState::Broken(reason) = &info.state else {
                return None;
            };
            let problem = format!("{} cannot run: {reason}", info.name());
            Some(Diagnostic::warning(
                ServiceId::Extensions,
                format!("broken:{}", info.id),
                problem,
            ))
        });
        let broken = broken.collect();
        (self.0.diagnostics).replace(ServiceId::Extensions, "broken:", broken);
        for damaged in host.take_damaged() {
            let lost = match &damaged.extension {
                None => "Every installed extension was turned off, because the list of what you \
                         allowed is damaged"
                    .to_owned(),
                Some(id) => {
                    let info = host.extension(id);
                    let name = info.map_or_else(|| id.clone(), |info| info.name().to_owned());
                    format!("The settings of {name} are back to their defaults")
                }
            };
            let problem = Diagnostic::set_aside(ServiceId::Extensions, &damaged.file, &lost);
            self.0.diagnostics.report(problem);
        }
    }

    fn carry_out(
        &self,
        event: HostEvent,
        host: &ExtensionHost,
        input: &Input,
        opener: &dyn Opener,
        notifier: &Notifier,
    ) {
        let name = |id: &str| {
            let info = host.extension(id);
            info.map_or_else(|| id.to_owned(), |info| info.name().to_owned())
        };
        match event {
            HostEvent::Show(target) => match target.kind {
                SurfaceKind::Page => {
                    *lock(&self.0.pending) = Some(target);
                    self.0.pages.publish(());
                    self.request(Request::OpenPage("extensions".into()));
                }
                SurfaceKind::Panel => self.request(Request::ShowPanel(target)),
                SurfaceKind::Background => {}
            },
            HostEvent::Notify {
                extension,
                title,
                body,
            } => notifier.info(format!("{}: {title}", name(&extension)), body),
            HostEvent::OpenUrl { extension, url } => {
                if let Err(error) = opener.open_url(&url) {
                    let title = format!("{} could not open a page", name(&extension));
                    notifier.error(title, error);
                }
            }
            HostEvent::Copy { extension, text } => {
                if let Err(error) = input.copy(&text) {
                    let title = format!("{} could not copy", name(&extension));
                    notifier.error(title, error);
                }
            }
            HostEvent::Failed { extension, message } => {
                notifier.error(format!("{} failed", name(&extension)), message);
            }
        }
    }

    fn request(&self, request: Request) {
        // Fails while quitting.
        let _ = self.0.requests.send(request);
    }

    /// The host: list, install, enable and configure extensions, and show their views with
    /// [`deck_ext::ExtensionSurface`]. Its events are taken care of. Do not keep it for longer than
    /// a call or a view.
    pub fn host(&self) -> Result<ExtensionHost, ServiceError> {
        self.0.slot.get()
    }

    /// The page an extension asked to be shown, once. The Extensions page looks when it is made and
    /// after each message of [`Self::pages`].
    pub fn take_page(&self) -> Option<Target> {
        lock(&self.0.pending).take()
    }

    /// A message whenever [`Self::take_page`] has something new.
    pub fn pages(&self) -> Receiver<()> {
        self.0.pages.subscribe()
    }

    /// Gives extensions the look of the application.
    pub(crate) fn set_theme(&self, theme: HostTheme) {
        *lock(&self.0.theme) = Some(theme.clone());
        if let Ok(host) = self.host() {
            host.set_theme(theme);
        }
    }

    /// Lets go of what extensions only need while the palette is open.
    pub(crate) fn palette_closed(&self) {
        if let Ok(host) = self.host() {
            host.trim_background(Duration::from_secs(30));
        }
    }

    /// Does what choosing the palette row with this id does, unless that is a command: it has to
    /// wait until the palette is gone, and then [`Self::run`] runs it.
    pub(crate) fn activate_row(&self, id: &str) -> Result<Chosen, String> {
        let row = lock(&self.0.rows).get(id).cloned();
        let row = row.ok_or("this result is gone")?;
        match &row.row.action {
            RowAction::Command { command, .. } => Ok(Chosen::Command {
                command: command.as_str().into(),
                row: Box::new(row),
            }),
            RowAction::Panel { .. } => self.run(&row).map(|()| Chosen::Panel),
            _ => self.run(&row).map(|()| Chosen::Done),
        }
    }

    /// Does what this palette row stands for.
    pub(crate) fn run(&self, row: &ExtensionRow) -> Result<(), String> {
        let host = self.host().map_err(|error| error.to_string())?;
        host.activate(row).map_err(|error| error.to_string())
    }

    pub(super) fn palette_rows(&self) -> Arc<dyn StreamProvider> {
        Arc::new(Rows(Arc::downgrade(&self.0)))
    }
}

/// Why there is no host, and what helps.
fn explain(paths: &Paths, error: &ExtError) -> ServiceError {
    // A file with the name of a folder cannot be told from the error on every system.
    let in_the_way = ["extensions", "extension-data"].into_iter().find(|name| {
        let path = paths.data_dir.join(name);
        path.symlink_metadata().is_ok() && !path.is_dir()
    });
    let folder = paths.data_dir.display();
    match in_the_way {
        Some(name) => ServiceError::unavailable(
            ServiceId::Extensions,
            format!("A file named {name} in {folder} is where the {name} folder should be"),
        )
        .with_fix("Move or delete it, then start Rizzy Deck again"),
        None => ServiceError::unavailable(ServiceId::Extensions, error).with_fix(format!(
            "Make sure that {folder} is a folder you can write to, then start Rizzy Deck again"
        )),
    }
}

/// What came of choosing a palette row of an extension.
pub(crate) enum Chosen {
    /// It is done.
    Done,
    /// It shows a panel, for which the palette has to stay open.
    Panel,
    /// It wants to run a command, by [`Extensions::run`].
    Command {
        command: CommandId,
        row: Box<ExtensionRow>,
    },
}

/// The rows of extensions, for the palette. Choosing one goes to [`Extensions::activate_row`],
/// because the palette's own actions do not know extensions.
///
/// Holds no more than a weak reference: the palette's thread must not be the one that ends the
/// services.
struct Rows(Weak<Inner>);

impl Rows {
    fn item(row: &ExtensionRow, query: &Query) -> Item {
        let id = format!("{ROW_PREFIX}{}:{}", row.extension, row.row.id);
        let fields = [
            Field::new(&row.row.subtitle, 0.6),
            Field::new(&row.extension_name, 0.5),
        ];
        let title = match &row.row.action {
            RowAction::Copy { .. } => "Copy",
            RowAction::OpenUrl { .. } => "Open in Browser",
            RowAction::Page { .. } | RowAction::Panel { .. } => "Open",
            _ => "Run",
        };
        // Never performed; see above.
        let primary = ItemAction::new(title, Action::CopyText(String::new()));
        let section = item::Section::Custom("Extensions".into());
        let mut new = Item::new(id.clone(), row.row.title.clone(), section, primary)
            .with_subtitle(row.row.subtitle.clone())
            .with_icon(Icon::symbol(row.row.icon.as_deref().unwrap_or("puzzle")))
            .with_accessory(item::Accessory::Text(row.extension_name.clone()));
        new = match (&row.matched, query.match_item(&id, &row.row.title, &fields)) {
            (Some(_), Some(matched)) => new.with_match(matched),
            (Some(_), None) => new.with_score(KEYWORD_SCORE),
            (None, _) => new.with_score(ANSWER_SCORE).untracked(),
        };
        new
    }
}

impl StreamProvider for Rows {
    fn id(&self) -> &str {
        "extensions"
    }

    fn title(&self) -> &str {
        "Extensions"
    }

    fn query(&self, query: &Query, sink: &StreamSink) {
        let Some(service) = self.0.upgrade().map(Extensions) else {
            return;
        };
        let Ok(host) = service.host() else {
            return;
        };
        let results = host.query_palette(query.text());
        lock(&service.0.rows).clear();
        let deliver = |rows: Vec<ExtensionRow>| {
            let mut items = Vec::new();
            {
                let mut known = lock(&service.0.rows);
                for row in rows {
                    let item = Self::item(&row, query);
                    // Rows add up here, so an extension cannot take back what it gave.
                    if known.insert(item.id.clone(), row).is_none() {
                        items.push(item);
                    }
                }
            }
            sink.push(items).is_ok()
        };
        let mut rows = results.rows.clone();
        rows.extend(pages(&host, query.text()));
        if !deliver(rows) || !results.is_waiting() {
            return;
        }
        let mut waited = Duration::ZERO;
        while waited < PATIENCE && !query.is_cancelled() {
            match results.recv_timeout(LOOK) {
                Some(rows) => {
                    if !deliver(rows) {
                        return;
                    }
                }
                None => waited += LOOK,
            }
        }
    }
}

/// The pages of enabled extensions that `text` finds, but for those that a command or a palette row
/// of the extension opens already.
fn pages(host: &ExtensionHost, text: &str) -> Vec<ExtensionRow> {
    let matcher = FuzzyMatcher::new(text);
    let mut rows = Vec::new();
    for info in host.extensions() {
        let Some(manifest) = info.manifest else {
            continue;
        };
        if info.state != ExtensionState::Enabled {
            continue;
        }
        for page in &manifest.pages {
            if text.trim().is_empty() || has_entry(&manifest, &page.id) {
                continue;
            }
            // Also found by the name of the extension, which is in the row's trailing text.
            let matched = matcher.matches(&page.title).or_else(|| {
                let mut found = matcher.matches(&manifest.name)?;
                found.indices.clear();
                Some(found)
            });
            if matched.is_none() {
                continue;
            }
            rows.push(ExtensionRow {
                extension: info.id.clone(),
                extension_name: manifest.name.clone(),
                row: PaletteRow {
                    // No id of the manifest has a colon.
                    id: format!("page:{}", page.id),
                    title: page.title.clone(),
                    subtitle: "Open page".into(),
                    icon: page.icon.clone(),
                    action: RowAction::Page {
                        page: page.id.clone(),
                        params: Default::default(),
                    },
                },
                matched,
            });
        }
    }
    rows
}

/// Whether the palette has something of the extension's own that opens the page.
fn has_entry(manifest: &Manifest, id: &str) -> bool {
    let command = manifest
        .commands
        .iter()
        .any(|command| matches!(&command.action, CommandAction::Page { page } if page == id));
    let item = (manifest.palette.items.iter())
        .any(|item| matches!(&item.action, RowAction::Page { page, .. } if page == id));
    command || item
}
