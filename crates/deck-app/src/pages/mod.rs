//! The pages of the main window.
//!
//! A page is a module with a view that implements [`Page`]. Every page of the application is
//! already listed in [`all`], so filling one in touches nothing outside its own directory.

pub mod ai;
pub mod app_router;
pub mod clipboard;
pub mod diagnostics;
pub mod emoji;
pub mod extensions;
pub mod macros;
pub mod media;
pub mod mixer;
pub mod radial;
pub mod recorder;
pub mod scan;
pub mod settings;
pub mod shortcuts;
pub mod songs;
pub mod soundboard;
pub mod voice_changer;

use crate::services::Services;
use crate::ui::Unsaved;
use deck_palette::open::Opener;
use gpui_kit::{AnyView, App, AppContext as _, Context, FocusHandle, Render, Window};
use std::rc::Rc;

/// A page of the main window.
///
/// The view is made when the page is first opened in a window, and stays with the window. State
/// that must outlive it belongs in a global that [`Self::install`] sets up. Back ends are in
/// [`crate::services::Services`] already.
///
/// The view lives on, unseen, while another page is open. What costs something for as long as it is
/// subscribed (preview frames, meters, a spectrum) starts and ends in [`Self::shown`].
pub trait Page: Render + Sized {
    /// Identifies the page: "mixer". The command `<id>.open` opens it.
    const ID: &'static str;
    /// The title in the sidebar.
    const TITLE: &'static str;
    /// The Lucide name of the icon, such as "sliders-vertical".
    const ICON: &'static str;

    /// Whether files can be dropped on the page. Elsewhere the window takes them, and opens them in the viewer.
    const TAKES_FILES: bool = false;

    /// Runs once when the application starts, before any window opens and before the back ends
    /// start. Register the feature's own commands and settings with [`crate::services::Services`]
    /// here.
    fn install(cx: &mut App) {
        let _ = cx;
    }

    /// Builds the view.
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self;

    /// The page came on the screen, or another page took its place. The first call follows
    /// [`Self::new`] at once.
    ///
    /// Subscribe here to what only matters while somebody looks, such as
    /// `RecorderHandle::frames`, `Audio::subscribe_meters` and `Audio::spectrum`, and drop it when
    /// `visible` is false. When the window closes the view is dropped instead, without a call, so
    /// keep the subscriptions in its fields.
    fn shown(&mut self, visible: bool, window: &mut Window, cx: &mut Context<Self>) {
        let _ = (visible, window, cx);
    }

    /// Shows a part of the page: "channel/3/effects". The page is on the screen and has the keyboard
    /// already. The page says which parts it has, and does nothing about others.
    fn go_to(&mut self, part: &str, window: &mut Window, cx: &mut Context<Self>) {
        let _ = (window, cx);
        log::debug!("the page {} has no part {part:?}", Self::ID);
    }

    /// What gets the keyboard when the page opens. A page with key bindings of its own needs this,
    /// as an element inside its key context.
    fn initial_focus(&self) -> Option<FocusHandle> {
        None
    }

    /// What the user has changed here and not saved, and would not find again without looking for it. The user is
    /// asked about it before the window closes or the application quits.
    fn unsaved(&self, cx: &mut Context<Self>) -> Option<Unsaved> {
        let _ = cx;
        None
    }
}

/// The view of a page in a window.
pub(crate) struct OpenedPage {
    pub view: AnyView,
    pub focus: Option<FocusHandle>,
    /// [`Page::shown`]
    pub shown: ShownHook,
    /// [`Page::go_to`]
    pub go_to: PartHook,
    /// [`Page::unsaved`]
    pub unsaved: UnsavedHook,
}

type UnsavedHook = Rc<dyn Fn(&mut App) -> Option<Unsaved>>;
type ShownHook = Rc<dyn Fn(bool, &mut Window, &mut App)>;
type PartHook = Rc<dyn Fn(&str, &mut Window, &mut App)>;

/// A page as the shell knows it.
#[derive(Clone, Copy)]
pub struct PageEntry {
    /// [`Page::ID`]
    pub id: &'static str,
    /// [`Page::TITLE`]
    pub title: &'static str,
    /// [`Page::ICON`]
    pub icon: &'static str,
    /// [`Page::TAKES_FILES`]
    pub(crate) takes_files: bool,
    pub(crate) install: fn(&mut App),
    pub(crate) build: fn(&mut Window, &mut App) -> OpenedPage,
}

impl PageEntry {
    /// The entry of a page.
    pub const fn of<P: Page>() -> Self {
        Self {
            id: P::ID,
            title: P::TITLE,
            icon: P::ICON,
            takes_files: P::TAKES_FILES,
            install: P::install,
            build: |window, cx| {
                let page = cx.new(|cx| P::new(window, cx));
                let asked = page.clone();
                OpenedPage {
                    unsaved: Rc::new(move |cx| asked.update(cx, |page, cx| page.unsaved(cx))),
                    focus: page.read(cx).initial_focus(),
                    view: page.clone().into(),
                    shown: Rc::new({
                        let page = page.clone();
                        move |visible, window, cx| {
                            page.update(cx, |page, cx| page.shown(visible, window, cx));
                        }
                    }),
                    go_to: Rc::new(move |part, window, cx| {
                        page.update(cx, |page, cx| page.go_to(part, window, cx));
                    }),
                }
            },
        }
    }
}

/// Every page, in the order of the sidebar. The last ones stand apart at its bottom; see
/// [`FOOTER_PAGES`].
pub fn all() -> &'static [PageEntry] {
    const PAGES: &[PageEntry] = &[
        PageEntry::of::<recorder::RecorderPage>(),
        PageEntry::of::<media::MediaPage>(),
        PageEntry::of::<mixer::MixerPage>(),
        PageEntry::of::<voice_changer::VoiceChangerPage>(),
        PageEntry::of::<soundboard::SoundboardPage>(),
        // Without it, there is nothing to recognize songs with.
        #[cfg(feature = "shazam")]
        PageEntry::of::<songs::SongsPage>(),
        PageEntry::of::<app_router::AppRouterPage>(),
        PageEntry::of::<macros::MacrosPage>(),
        PageEntry::of::<radial::RadialPage>(),
        PageEntry::of::<clipboard::ClipboardPage>(),
        PageEntry::of::<emoji::EmojiPage>(),
        PageEntry::of::<scan::ScanPage>(),
        PageEntry::of::<ai::AiPage>(),
        PageEntry::of::<extensions::ExtensionsPage>(),
        PageEntry::of::<shortcuts::ShortcutsPage>(),
        PageEntry::of::<diagnostics::DiagnosticsPage>(),
        PageEntry::of::<settings::SettingsPage>(),
    ];
    PAGES
}

/// How many pages, from the end of [`all`], are at the bottom of the sidebar.
pub const FOOTER_PAGES: usize = 2;

/// The page with this id, or the one that had it [before](deck_core::renamed).
pub fn find(id: &str) -> Option<&'static PageEntry> {
    let id = &*deck_core::renamed::current(id);
    all().iter().find(|page| page.id == id)
}

/// Sets up every page's feature.
pub fn install(cx: &mut App) {
    for page in all() {
        (page.install)(cx);
    }
}

/// Opens something with the program of the system, which may take a moment to answer. If it does not work, the
/// user gets `problem` with the reason.
fn hand_over(
    services: &Services,
    problem: &'static str,
    open: impl FnOnce(&dyn Opener) -> Result<(), String> + Send + 'static,
    cx: &App,
) {
    let (finder, notify) = (services.finder.clone(), services.notify.clone());
    cx.background_spawn(async move {
        if let Err(error) = open(finder.opener().as_ref()) {
            notify.error(problem, error);
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::{Assets, icon_path};
    use gpui_kit::AssetSource as _;

    #[test]
    fn pages_are_distinct_and_have_icons() {
        for (index, page) in all().iter().enumerate() {
            assert_eq!(all().iter().position(|p| p.id == page.id), Some(index));
            let icon = Assets.load(&icon_path(page.icon)).unwrap();
            assert!(icon.is_some(), "{}", page.icon);
        }
    }

    #[test]
    fn pages_that_belong_together_are_next_to_each_other() {
        let ids: Vec<_> = all().iter().map(|page| page.id).collect();
        let wanted = [
            "recorder",
            "media",
            "mixer",
            "voice_changer",
            "soundboard",
            #[cfg(feature = "shazam")]
            "songs",
            "app_router",
            "macros",
            "radial_menus",
            "clipboard",
            "emoji",
            "scan",
            "ai",
            "extensions",
            "shortcuts",
            "diagnostics",
            "settings",
        ];
        assert_eq!(ids, wanted);
    }

    #[test]
    fn the_former_id_of_a_page_finds_it() {
        assert_eq!(find("soundpad").unwrap().id, "soundboard");
        assert!(find("nowhere").is_none());
    }
}
