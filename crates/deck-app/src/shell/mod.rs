//! The windows, and what the rest of the application asks of them.
//!
//! GPUI cannot hide a window, so hiding closes it and showing opens a new one. What must survive
//! that (the page last shown, the size of the window) is kept here.

mod area_window;
mod camera_window;
mod clipboard_window;
mod emoji_window;
mod leaving;
mod main_window;
#[cfg(any(target_os = "macos", test))]
mod menu;
mod notices;
mod palette_window;
mod scan_window;
pub(crate) mod screen_window;
mod song_window;
mod viewer_window;

pub use area_window::{AreaPicker, PickError, Wanted, pick};
pub use camera_window::show_camera;
pub use main_window::{MainWindow, page_width};
pub use scan_window::show_scan;
pub use song_window::{show_songs, shows_songs};

use crate::bridge;
use crate::cli::{RemoteCommand, SentPath};
use crate::emoji::EmojiStart;
use crate::pages::{self, PageEntry, settings};
use crate::scan;
use crate::services::input::{HAND_OVER, LOOK, LOOKS};
use crate::services::viewer::ViewJob;
use crate::services::{
    OwnWindow, Request, ScanSource, Services, TextToFix, deliver_place, fix_layout, other_settings,
    spawn,
};
use crate::songs;
use crate::system::tray::{Status, Tray};
use crate::theme::{self, ActiveTokens as _, Tokens};
use crate::viewer;
use deck_core::command::Invocation;
use deck_core::flume::Receiver;
use deck_core::renamed;
use deck_core::settings::General;
use gpui_kit::base::Root;
use gpui_kit::{App, AsyncApp, ClipboardItem, Global, Task, WindowBounds, WindowHandle};
use std::time::{Duration, Instant};

/// Identifies the windows to the desktop, which finds the icon and the name of the application by
/// it.
pub const APP_ID: &str = "rizzy-deck";

/// How long the process lives on after "quit", for the answer to reach whoever asked.
const QUIT_DELAY: Duration = Duration::from_millis(50);

/// How long a command waits for the services to start, one of which may have it.
const START_PATIENCE: Duration = Duration::from_secs(20);

/// How long a desktop that is still starting has to come up with a tray.
const TRAY_PATIENCE: Duration = Duration::from_secs(10);

/// How often the viewer that ran alone looks whether what was copied in it is still wanted.
const LINGER_STEP: Duration = Duration::from_secs(1);

/// A window that takes a moment to open.
enum Slot {
    Closed,
    Opening,
    Open(WindowHandle<Root>),
}

struct Shell {
    main: Slot,
    palette: Slot,
    clipboard: Slot,
    emoji: Slot,
    scan: Slot,
    camera: Slot,
    songs: Slot,
    viewers: viewer_window::Viewers,
    /// What the window with a scan result that is opening shows.
    session: Option<scan_window::Waiting>,
    /// The selection of a part of the screen that the user is asked for.
    area: Option<area_window::Picking>,
    /// How many there were.
    selections: u64,
    /// For each popup that is open or on its way, by its name: nothing that is typed is read.
    unread: Vec<(&'static str, OwnWindow)>,
    /// The page the main window shows, or shows next.
    page: &'static str,
    /// The part of that page that was asked for, until it is shown.
    part: Option<String>,
    /// Whether the main window that is opening was asked to show that page, and not just to open.
    direct: bool,
    /// Whether the user has seen the welcome in this run.
    greeted: bool,
    /// Where the emoji picker that is opening begins.
    start: Option<EmojiStart>,
    /// A panel of an extension for the palette that is opening.
    panel: Option<deck_ext::Target>,
    /// A text whose keyboard layout the palette that is opening is to fix.
    fix: Option<TextToFix>,
    /// Where the main window was.
    bounds: Option<WindowBounds>,
    tray: Option<Tray>,
    /// Waits for what is being saved, and then quits.
    quits: Option<Task<()>>,
    /// Starts the rest of the application while only the viewer runs.
    rest: Option<Rest>,
    /// How many things go on for the user that have no window right now, such as a file dialog.
    unseen: usize,
    /// Whether the viewer that ran alone waits until what was copied in it is replaced.
    lingers: bool,
    /// Whether the process ends in a moment.
    is_ending: bool,
}

type Rest = Box<dyn FnOnce(&mut App)>;

impl Global for Shell {}

/// Sets up the windows and carries out the requests from now on. Opens nothing yet.
pub fn install(requests: Receiver<Request>, cx: &mut App) {
    main_window::bind_keys(cx);
    crate::ui::bind_keys(cx);
    #[cfg(target_os = "macos")]
    menu::install(cx);
    cx.set_app_identity(APP_ID, deck_core::APP_NAME);
    cx.set_global(Shell {
        main: Slot::Closed,
        palette: Slot::Closed,
        clipboard: Slot::Closed,
        emoji: Slot::Closed,
        scan: Slot::Closed,
        camera: Slot::Closed,
        songs: Slot::Closed,
        viewers: Default::default(),
        session: None,
        area: None,
        selections: 0,
        unread: Vec::new(),
        page: pages::all()[0].id,
        part: None,
        direct: false,
        greeted: false,
        start: None,
        panel: None,
        fix: None,
        bounds: None,
        tray: None,
        quits: None,
        rest: None,
        unseen: 0,
        lingers: false,
        is_ending: false,
    });
    song_window::follow(cx);
    bridge::deliver_to_app(requests, cx, |requests, cx| {
        for request in requests {
            handle(request, cx);
        }
    })
    .detach();
}

/// Shows the tray icon, in the accent color.
pub fn show_tray(cx: &mut App) {
    let requests = Services::global(cx).requests();
    match Tray::new(theme::to_rgb(cx.tokens().accent), requests) {
        Ok(tray) => cx.global_mut::<Shell>().tray = Some(tray),
        Err(error) => log::warn!("{error}"),
    }
    cx.observe_global::<Tokens>(|cx| {
        let color = theme::to_rgb(cx.tokens().accent);
        if let Some(tray) = &cx.global::<Shell>().tray {
            tray.set_color(color);
        }
    })
    .detach();
}

/// Whether the user can see the tray icon.
fn tray_status(cx: &App) -> Status {
    let tray = cx.global::<Shell>().tray.as_ref();
    tray.map_or(Status::Missing, Tray::status)
}

/// Opens the main window after a while if there is neither a window nor a tray icon by then, since
/// nothing would show that the application runs.
pub fn open_without_tray(cx: &mut App) {
    cx.spawn(async move |cx| {
        cx.background_executor().timer(TRAY_PATIENCE).await;
        cx.update(|cx| {
            if !cx.global::<Shell>().is_ending
                && !has_window(cx)
                && tray_status(cx) != Status::Shown
            {
                log::warn!("there is no tray icon, so the window opens");
                main_window::show(cx);
            }
        });
    })
    .detach();
}

/// Whether a window is open or on its way.
fn has_window(cx: &App) -> bool {
    let shell = cx.global::<Shell>();
    let slots = [
        &shell.main,
        &shell.palette,
        &shell.clipboard,
        &shell.emoji,
        &shell.scan,
        &shell.camera,
        &shell.songs,
    ];
    let is_closed = |slot: &Slot| matches!(slot, Slot::Closed);
    !slots.into_iter().all(is_closed) || !shell.viewers.is_empty() || area_window::is_open(shell)
}

/// Leaves it at the viewer for now. `rest` starts the other parts of the application as soon as something needs
/// them; until then the process ends with its last window.
pub fn run_viewer_alone(rest: impl FnOnce(&mut App) + 'static, cx: &mut App) {
    cx.global_mut::<Shell>().rest = Some(Box::new(rest));
    cx.on_window_closed(|cx, _| end_if_unused(cx)).detach();
}

/// Whether the rest of the application was not started.
fn is_viewer_alone(cx: &App) -> bool {
    cx.global::<Shell>().rest.is_some()
}

/// Starts the rest of the application if only the viewer runs so far.
pub(crate) fn start_deck(cx: &mut App) {
    let Some(rest) = cx.global_mut::<Shell>().rest.take() else {
        return;
    };
    log::info!("the rest of the application starts");
    rest(cx);
    open_without_tray(cx);
}

/// Ends the viewer that runs alone when nothing is left of it that the user sees or waits for.
fn end_if_unused(cx: &mut App) {
    let shell = cx.global::<Shell>();
    if !is_viewer_alone(cx) || shell.is_ending || shell.unseen > 0 || has_window(cx) {
        return;
    }
    if Services::global(cx).exports.is_busy() {
        leaving::when_saved(cx, end_if_unused);
    } else if Services::global(cx).copying.holds() {
        linger(cx);
    } else {
        end_now(cx);
    }
}

/// Looks again in a moment whether the viewer that ran alone can end. Until then other programs can paste what was
/// copied in it.
fn linger(cx: &mut App) {
    if std::mem::replace(&mut cx.global_mut::<Shell>().lingers, true) {
        return;
    }
    cx.spawn(async move |cx| {
        cx.background_executor().timer(LINGER_STEP).await;
        cx.update(|cx| {
            cx.global_mut::<Shell>().lingers = false;
            end_if_unused(cx);
        });
    })
    .detach();
}

/// Does something for the user that may have no window for a while, such as a file dialog. The viewer that runs alone
/// does not end meanwhile.
pub(crate) fn spawn_unseen(work: impl AsyncFnOnce(&mut AsyncApp) + 'static, cx: &mut App) {
    cx.global_mut::<Shell>().unseen += 1;
    cx.spawn(async move |cx| {
        work(cx).await;
        // Behind what was asked for at the end of the work, such as a window.
        cx.update(|cx| Services::global(cx).request(Request::UnseenIsDone));
    })
    .detach();
}

/// Whether it takes more than the viewer to carry this out.
fn needs_deck(request: &Request) -> bool {
    match request {
        Request::HidePalette
        | Request::HideAll
        | Request::GiveBack(_)
        | Request::UnseenIsDone
        | Request::View(_)
        | Request::OpenFile
        | Request::Notify(_)
        | Request::Copy(_)
        | Request::Quit
        | Request::End
        | Request::Restart => false,
        Request::Scan(job) => matches!(job.source, ScanSource::Screen | ScanSource::Camera),
        Request::Remote(command, _) => command.needs_deck(),
        Request::TogglePalette
        | Request::ShowPalette
        | Request::ToggleClipboard
        | Request::PasteEntry(_)
        | Request::ToggleEmoji(_)
        | Request::FixText(_)
        | Request::FixLayout
        | Request::ShowWindow
        | Request::OpenPage(_)
        | Request::OpenAt { .. }
        | Request::OpenSetting(_)
        | Request::RecognizeSong(_)
        | Request::AskAboutSongs
        | Request::ShowPanel(_)
        | Request::Invoke(_) => true,
    }
}

fn handle(request: Request, cx: &mut App) {
    if needs_deck(&request) && !cx.global::<Shell>().is_ending {
        start_deck(cx);
    }
    match request {
        Request::TogglePalette => match cx.global::<Shell>().palette {
            Slot::Closed => palette_window::show(cx),
            _ => palette_window::hide(cx),
        },
        Request::ShowPalette => palette_window::show(cx),
        Request::HidePalette => palette_window::hide(cx),
        Request::ToggleClipboard => match cx.global::<Shell>().clipboard {
            Slot::Closed => clipboard_window::show(cx),
            _ => clipboard_window::hide(cx),
        },
        Request::PasteEntry(place) => deliver_place(place, cx),
        Request::ToggleEmoji(start) => match cx.global::<Shell>().emoji {
            Slot::Closed => emoji_window::show(start, cx),
            // Another category, or a text to style: the picker is wanted for that.
            _ if start != EmojiStart::default() => emoji_window::show(start, cx),
            _ => emoji_window::hide(cx),
        },
        Request::FixText(text) => palette_window::fix_text(text, cx),
        Request::FixLayout => fix_layout(cx),
        Request::GiveBack(window) => drop(window),
        Request::UnseenIsDone => {
            cx.global_mut::<Shell>().unseen -= 1;
            end_if_unused(cx);
        }
        Request::ShowWindow => main_window::show(cx),
        Request::HideAll => {
            area_window::hide(cx);
            palette_window::hide(cx);
            clipboard_window::hide(cx);
            emoji_window::hide(cx);
            scan_window::hide(cx);
            camera_window::hide(cx);
            song_window::hide(cx);
            viewer_window::hide(cx);
            main_window::hide(cx);
        }
        Request::View(job) => viewer_window::show(job, cx),
        Request::OpenFile => viewer::choose_and_open(cx),
        Request::OpenPage(page) => open_page(&page, None, cx),
        Request::OpenAt { page, part } => open_page(&page, Some(part), cx),
        Request::OpenSetting(id) => {
            if let Some(id) = id {
                settings::set_target(renamed::current(&id).into_owned(), cx);
            }
            open_page(<settings::SettingsPage as pages::Page>::ID, None, cx);
        }
        Request::Scan(job) => scan::begin(job, cx),
        Request::RecognizeSong(job) => songs::begin(job, cx),
        Request::AskAboutSongs => {
            Services::global(cx).songs.ask_only();
            show_songs(cx);
        }
        Request::ShowPanel(target) => palette_window::show_panel(target, cx),
        Request::Invoke(invocation) => {
            let services = Services::global(cx).clone();
            if let Err(error) = services.commands.invoke(&invocation) {
                let command = services.commands.get(invocation.command.as_str());
                let title = command.map_or(invocation.command.to_string(), |command| command.title);
                services.notify.error(title, error);
            }
        }
        Request::Notify(notice) => notices::show(notice, cx),
        Request::Copy(text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
        Request::Quit => leaving::quit(cx, end_now),
        Request::End => end_now(cx),
        Request::Restart => leaving::quit(cx, |cx| end(cx, App::restart)),
        // Without an answer the other process tries again, and may become the instance.
        Request::Remote(_, reply) if cx.global::<Shell>().is_ending => drop(reply),
        Request::Remote(command, reply) if is_to_come(&command, cx) => {
            let services = Services::global(cx).clone();
            let spawned = spawn("early command", move || {
                services.wait_started(START_PATIENCE);
                services.request(Request::Remote(command, reply));
            });
            if let Err(error) = spawned {
                log::error!("a command is not carried out: {error}");
            }
        }
        Request::Remote(command, reply) => {
            let result = carry_out(command, cx);
            if reply.send(result).is_err() {
                log::debug!("the other process did not wait for the answer");
            }
        }
    }
}

/// Whether a command is not known only because the service that has it is still starting.
fn is_to_come(command: &RemoteCommand, cx: &App) -> bool {
    let RemoteCommand::Invoke { id, .. } = command else {
        return false;
    };
    let services = Services::global(cx);
    services.commands.get(id.as_str()).is_none() && !services.wait_started(Duration::ZERO)
}

/// Lets what is typed be read again once a window of ours has given the keyboard back. A command that was
/// run in it comes first.
pub(crate) fn give_back(window: OwnWindow, cx: &mut App) {
    // The window goes only after this.
    window.gives_back();
    cx.spawn(async move |cx| {
        cx.background_executor().timer(HAND_OVER).await;
        for _ in 0..LOOKS {
            if cx.update(|cx| Services::global(cx).input.focus().is_settled()) {
                break;
            }
            cx.background_executor().timer(LOOK).await;
        }
        cx.update(|cx| Services::global(cx).request(Request::GiveBack(window)));
    })
    .detach();
}

fn carry_out(command: RemoteCommand, cx: &mut App) -> Result<(), String> {
    let request = match command {
        RemoteCommand::TogglePalette => Request::TogglePalette,
        RemoteCommand::Show => Request::ShowWindow,
        // It runs by now.
        RemoteCommand::StartDeck => return Ok(()),
        RemoteCommand::Hide => Request::HideAll,
        RemoteCommand::Quit => Request::Quit,
        RemoteCommand::Settings { id } => {
            let settings = &Services::global(cx).settings;
            if let Some(id) = &id
                && settings.get_value(id).is_none()
                && !other_settings().iter().any(|other| other.id == *id)
            {
                return Err(format!("there is no setting \"{id}\""));
            }
            Request::OpenSetting(id)
        }
        RemoteCommand::Open { files, activation } => {
            let job = ViewJob {
                activation,
                ..ViewJob::of_files(files.into_iter().map(|SentPath(file)| file))
            };
            if cfg!(windows) {
                viewer_window::show_together(job, Instant::now(), cx);
                return Ok(());
            }
            Request::View(job)
        }
        RemoteCommand::Invoke { id, args } => {
            let commands = Services::global(cx).commands.clone();
            return commands
                .invoke(&Invocation::with_args(id, args))
                .map_err(|error| error.to_string());
        }
    };
    handle(request, cx);
    Ok(())
}

fn open_page(id: &str, part: Option<String>, cx: &mut App) {
    let Some(page) = pages::find(id) else {
        log::warn!("there is no page {id:?}");
        return;
    };
    let shell = cx.global_mut::<Shell>();
    shell.page = page.id;
    shell.part = part;
    shell.direct = !matches!(shell.main, Slot::Open(_));
    if let Slot::Open(window) = cx.global::<Shell>().main {
        open_in(window, page, cx);
    }
    main_window::show(cx);
}

fn open_in(window: WindowHandle<Root>, page: &'static PageEntry, cx: &mut App) {
    // Fails when the window is closing, and then the next one opens at the page.
    let _ = window.update(cx, |root, window, cx| {
        if let Ok(view) = root.view().clone().downcast::<MainWindow>() {
            view.update(cx, |view, cx| view.open(page, window, cx));
        }
    });
}

/// Whether the window that is being made was asked to show a page. That counts once.
fn take_direct(cx: &mut App) -> bool {
    cx.has_global::<Shell>() && std::mem::take(&mut cx.global_mut::<Shell>().direct)
}

/// The part to show of the page that opens. That counts once, too.
fn take_part(cx: &mut App) -> Option<String> {
    match cx.has_global::<Shell>() {
        true => cx.global_mut::<Shell>().part.take(),
        false => None,
    }
}

/// What was put off for the viewer. `may_end` says whether the application may end with its last window.
fn last_viewer_closed(may_end: bool, cx: &mut App) {
    // Alone, it ends once nothing else goes on.
    if is_viewer_alone(cx) || !matches!(cx.global::<Shell>().main, Slot::Closed) {
        return;
    }
    if may_end && closing_quits(cx) {
        leaving::quit(cx, end_now);
    } else if tray_status(cx) != Status::Shown {
        open_without_tray(cx);
    }
}

/// Whether nothing would show that the application runs once the main window is closed, so that it ends as well.
fn closing_quits(cx: &App) -> bool {
    let keep_running = Services::global(cx).settings.get::<General>().close_to_tray;
    // Without a tray icon there would be no way back.
    !keep_running || !matches!(tray_status(cx), Status::Shown | Status::Starting)
}

/// Looks after an application whose main window was closed, and that goes on.
fn main_window_closed(cx: &mut App) {
    if tray_status(cx) == Status::Starting {
        open_without_tray(cx);
    }
}

fn end_now(cx: &mut App) {
    end(cx, |cx| cx.quit());
}

/// Closes the windows, and then ends the process with `how`.
fn end(cx: &mut App, how: fn(&mut App)) {
    cx.global_mut::<Shell>().is_ending = true;
    // GPUI's Wayland client panics when quitting itself has to close a window that holds a Native
    // Shell or composition surface (gpui-fast-linux 0.1.24), so they go first.
    area_window::hide(cx);
    palette_window::hide(cx);
    clipboard_window::hide(cx);
    emoji_window::hide(cx);
    scan_window::hide(cx);
    camera_window::hide(cx);
    song_window::hide(cx);
    viewer_window::hide(cx);
    main_window::hide(cx);
    // Fails when it does not run, and then no menu is open.
    let _ = Services::global(cx).radial.cancel();
    cx.spawn(async move |cx| {
        cx.background_executor().timer(QUIT_DELAY).await;
        cx.update(how);
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app;
    use crate::services::headless::settle;
    use deck_core::paths::Paths;
    use deck_core::settings::SettingsStore;
    use gpui_kit::{AppContext as _, TestAppContext};

    fn start(cx: &mut TestAppContext) -> Services {
        // The main window has threads of the services look for media, which wake its tasks.
        cx.executor().allow_parking();
        let (services, requests) =
            Services::new(Paths::with_root("/nowhere"), SettingsStore::in_memory());
        cx.update(|cx| app::install(services.clone(), requests, cx));
        services
    }

    #[gpui_kit::test]
    fn without_a_tray_a_window_opens(cx: &mut TestAppContext) {
        start(cx);
        cx.update(open_without_tray);
        cx.run_until_parked();
        assert!(cx.windows().is_empty());
        cx.executor().advance_clock(TRAY_PATIENCE);
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 1);
    }

    /// What the main window shows: the welcome, or a page by its id.
    fn shown(cx: &mut TestAppContext) -> Option<&'static str> {
        cx.run_until_parked();
        cx.update(|cx| {
            let shell = cx.global::<Shell>();
            let (page, Slot::Open(window)) = (shell.page, &shell.main) else {
                return None;
            };
            let view = window.read(cx).ok()?.view().clone();
            let main = view.downcast::<MainWindow>().ok()?;
            Some(if main.read(cx).is_greeting() {
                "welcome"
            } else {
                page
            })
        })
    }

    #[gpui_kit::test]
    fn a_page_that_was_asked_for_comes_before_the_welcome(cx: &mut TestAppContext) {
        start(cx);
        cx.update(pages::shortcuts::greet);
        let first = |request: Request, cx: &mut TestAppContext| {
            cx.update(|cx| handle(request, cx));
            shown(cx)
        };
        let page = first(Request::OpenPage("mixer".into()), cx);
        assert_eq!(page, Some("mixer"));
        cx.update(main_window::hide);
        assert_eq!(first(Request::OpenSetting(None), cx), Some("settings"));
        cx.update(main_window::hide);
        // Nobody has seen it yet, so it is still to come.
        assert_eq!(first(Request::ShowWindow, cx), Some("welcome"));
        // Now that it is there, a page takes its place for good.
        assert_eq!(first(Request::OpenPage("mixer".into()), cx), Some("mixer"));
        cx.update(main_window::hide);
        assert_eq!(first(Request::ShowWindow, cx), Some("mixer"));
    }

    #[gpui_kit::test]
    fn closing_the_window_closes_the_welcome(cx: &mut TestAppContext) {
        let services = start(cx);
        cx.update(pages::shortcuts::greet);
        cx.update(|cx| handle(Request::ShowWindow, cx));
        assert_eq!(shown(cx), Some("welcome"));
        // Hiding all windows is not about the welcome.
        cx.update(|cx| handle(Request::HideAll, cx));
        cx.update(|cx| handle(Request::ShowWindow, cx));
        assert_eq!(shown(cx), Some("welcome"));
        let window = cx.windows()[0];
        cx.update_window(window, |_, window, cx| main_window::close(window, cx))
            .unwrap();
        let settings = &services.settings;
        assert!(settings.get::<pages::shortcuts::WelcomeSettings>().closed);
    }

    #[gpui_kit::test]
    fn a_first_command_that_fails_does_not_leave_the_process_unseen(cx: &mut TestAppContext) {
        start(cx);
        let command = RemoteCommand::Settings {
            id: Some("bogus.id".into()),
        };
        cx.update(|cx| app::carry_out_first(command, cx));
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 1);
    }

    /// The Explorer starts a process for each of the files that are opened together.
    #[gpui_kit::test]
    fn files_that_are_opened_together_share_a_window(cx: &mut TestAppContext) {
        start(cx);
        let now = Instant::now();
        let open = |name: &str, after: u64, cx: &mut TestAppContext| {
            let job = ViewJob::of_files([format!("/nowhere/{name}").into()]);
            let now = now + Duration::from_millis(after);
            cx.update(|cx| viewer_window::show_together(job, now, cx));
        };
        let counts = |cx: &mut TestAppContext| {
            cx.run_until_parked();
            let mut counts = Vec::new();
            for window in cx.windows() {
                let window = window.downcast::<Root>().unwrap();
                let view = window.read_with(cx, |root, _| root.view().clone()).unwrap();
                let view = view.downcast::<viewer::ViewerView>().unwrap();
                counts.push(view.read_with(cx, |view, _| (view.position(), view.count())));
            }
            counts
        };
        open("b 10.png", 0, cx);
        open("b 9.png", 200, cx);
        // The window is still opening, and is there for the next one.
        settle(cx, "the window", |cx| cx.windows().len() == 1);
        open("b 11.png", 400, cx);
        open("b 11.png", 410, cx);
        assert_eq!(counts(cx), [(Some(2), 3)]);
        // Too late for them.
        open("c.png", 700, cx);
        settle(cx, "the window", |cx| cx.windows().len() == 2);
        assert_eq!(counts(cx)[0], (Some(2), 3));
        // One that is shown already does not start anything.
        open("c.png", 1000, cx);
        open("d.png", 1010, cx);
        settle(cx, "the window", |cx| cx.windows().len() == 3);
    }
}
