//! The switch that leaves unchanged frames out of the file of a source, on its card and in its row, and in the
//! menus of both. It is an experiment, and says so wherever it is.

use super::RecorderPage;
use super::studio::keyed_item;
use super::widgets::toggle_button;
use crate::ui::does;
use deck_recorder::{IsoMedia, IsoSource, SourceSpec};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::*;

/// What it is called.
pub(super) const TITLE: &str = "Skip unchanged frames (experimental)";
/// What it does, and what to look out for.
pub(super) const ABOUT: &str = "Experimental: a frame that is the same as the one before is left out, which \
     makes the file of a mostly still picture smaller. Some players handle the uneven frame rate badly; Export \
     makes a file that every player handles.";

/// The picture of a file for which there is this choice: not that of a camera, which is never still.
fn choosable(source: &IsoSource) -> Option<&SourceSpec> {
    match &source.media {
        IsoMedia::Video { source, .. } if source.can_stand_still() => Some(source),
        _ => None,
    }
}

impl RecorderPage {
    /// Whether unchanged frames of this source are left out.
    pub(super) fn skips_unchanged(&self, source: &IsoSource) -> bool {
        choosable(source).is_some_and(|source| self.setup.skips_unchanged(source))
    }

    fn toggle_skipping(&mut self, source: &SourceSpec, cx: &mut Context<Self>) {
        let on = !self.setup.skips_unchanged(source);
        self.edit_setup(|setup| setup.set_skips_unchanged(source, on), cx);
    }

    /// The button for it. `None` if there is no such choice.
    pub(super) fn skip_button(
        &self,
        source: &IsoSource,
        name: &str,
        cx: &mut Context<Self>,
    ) -> Option<Button> {
        let spec = choosable(source)?.clone();
        let is_on = self.setup.skips_unchanged(&spec);
        let when = match self.is_recording() {
            true => " It counts from the next recording on.",
            false => "",
        };
        let label = format!("Skip unchanged frames of {name}, experimental");
        let button = toggle_button("skip-unchanged", "copy-minus", label, (is_on, true), cx)
            .xsmall()
            .tooltip(format!("Skip unchanged frames. {ABOUT}{when}"))
            .on_click(cx.listener(move |this, _, _, cx| {
                // What it stands on has a tick of its own.
                cx.stop_propagation();
                this.toggle_skipping(&spec, cx);
            }));
        Some(button)
    }

    /// The same in a menu, after what is there.
    pub(super) fn skip_item(
        menu: PopupMenu,
        page: &Entity<Self>,
        source: &IsoSource,
        cx: &App,
    ) -> PopupMenu {
        let Some(spec) = choosable(source).cloned() else {
            return menu;
        };
        let item = keyed_item(TITLE, None).checked(page.read(cx).setup.skips_unchanged(&spec));
        menu.item(does(page, item, move |page, _, cx| {
            page.toggle_skipping(&spec, cx);
        }))
    }
}
