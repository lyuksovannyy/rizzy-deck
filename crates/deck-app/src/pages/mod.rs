//! The pages of the main window.
//!
//! A page is a module with a view that implements [`Page`]. Every page of the application is
//! already listed in [`all`], so filling one in touches nothing outside its own directory.

pub mod ai;
pub mod extensions;
pub mod macros;
pub mod mixer;
pub mod recorder;
pub mod settings;
pub mod soundpad;

use gpui_kit::{AnyView, App, AppContext as _, Context, FocusHandle, Render, Window};

/// A page of the main window.
///
/// The view is made when the page is first opened in a window, and stays with the window. State
/// that must outlive it belongs in a global that [`Self::install`] sets up. Back ends are in
/// [`crate::services::Services`] already.
pub trait Page: Render + Sized {
    /// Identifies the page: "mixer". The command `<id>.open` opens it.
    const ID: &'static str;
    /// The title in the sidebar.
    const TITLE: &'static str;
    /// The Lucide name of the icon, such as "sliders-vertical".
    const ICON: &'static str;

    /// Runs once when the application starts, before any window opens and before the back ends
    /// start. Register the feature's own commands and settings with [`crate::services::Services`]
    /// here.
    fn install(cx: &mut App) {
        let _ = cx;
    }

    /// Builds the view.
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self;

    /// What gets the keyboard when the page opens. A page with key bindings of its own needs this,
    /// as an element inside its key context.
    fn initial_focus(&self) -> Option<FocusHandle> {
        None
    }
}

/// A page as the shell knows it.
#[derive(Clone, Copy)]
pub struct PageEntry {
    /// [`Page::ID`]
    pub id: &'static str,
    /// [`Page::TITLE`]
    pub title: &'static str,
    /// [`Page::ICON`]
    pub icon: &'static str,
    pub(crate) install: fn(&mut App),
    pub(crate) build: fn(&mut Window, &mut App) -> (AnyView, Option<FocusHandle>),
}

impl PageEntry {
    /// The entry of a page.
    pub const fn of<P: Page>() -> Self {
        Self {
            id: P::ID,
            title: P::TITLE,
            icon: P::ICON,
            install: P::install,
            build: |window, cx| {
                let page = cx.new(|cx| P::new(window, cx));
                let focus = page.read(cx).initial_focus();
                (page.into(), focus)
            },
        }
    }
}

/// Every page, in the order of the sidebar. The last ones stand apart at its bottom; see
/// [`FOOTER_PAGES`].
pub fn all() -> &'static [PageEntry] {
    const PAGES: &[PageEntry] = &[
        PageEntry::of::<recorder::RecorderPage>(),
        PageEntry::of::<mixer::MixerPage>(),
        PageEntry::of::<soundpad::SoundpadPage>(),
        PageEntry::of::<macros::MacrosPage>(),
        PageEntry::of::<ai::AiPage>(),
        PageEntry::of::<extensions::ExtensionsPage>(),
        PageEntry::of::<settings::SettingsPage>(),
    ];
    PAGES
}

/// How many pages, from the end of [`all`], are at the bottom of the sidebar.
pub const FOOTER_PAGES: usize = 1;

/// The page with this id.
pub fn find(id: &str) -> Option<&'static PageEntry> {
    all().iter().find(|page| page.id == id)
}

/// Sets up every page's feature.
pub fn install(cx: &mut App) {
    for page in all() {
        (page.install)(cx);
    }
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
}
