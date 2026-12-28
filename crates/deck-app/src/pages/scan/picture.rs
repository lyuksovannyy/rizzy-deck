//! Reading in a picture that is not on the screen: one that is dropped on the page, chosen, or copied.

use crate::scan;
use crate::services::{ScanJob, ScanSource};
use crate::shell::Wanted;
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{
    EntryMenu as _, EntryMenus as _, ICON_GAP, Named as _, ROW_INSET, SectionHeader, does, icon,
};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::PathBuf;

/// What can be done with the picture. The buttons and the menu both take it from here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Act {
    Read(Wanted),
    Choose,
    Forget,
}

impl Act {
    const ALL: [Self; 4] = [
        Self::Read(Wanted::Text),
        Self::Read(Wanted::Code),
        Self::Choose,
        Self::Forget,
    ];

    const fn title(self) -> &'static str {
        match self {
            Self::Read(Wanted::Text) => "Copy Text",
            Self::Read(Wanted::Code) => "Scan Code",
            Self::Choose => "Choose Another Picture\u{2026}",
            Self::Forget => "Clear",
        }
    }
}

/// The place for a picture; see the module.
pub struct PictureArea {
    /// The picture, and what it is called.
    chosen: Option<(ScanSource, SharedString)>,
    problem: Option<SharedString>,
    /// Whether files are dragged over the page.
    is_target: bool,
    focus: FocusHandle,
    /// Where the menu of the picture opens.
    current: FocusHandle,
}

impl PictureArea {
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        Self {
            chosen: None,
            problem: None,
            is_target: false,
            focus: cx.focus_handle().tab_index(0).tab_stop(true),
            current: cx.focus_handle(),
        }
    }

    /// Where the picture is that was chosen.
    pub fn chosen(&self) -> Option<&ScanSource> {
        self.chosen.as_ref().map(|(source, _)| source)
    }

    /// Whether files are over the page now, which can be dropped.
    pub(super) fn set_target(&mut self, is_target: bool, cx: &mut Context<Self>) {
        if self.is_target != is_target {
            self.is_target = is_target;
            cx.notify();
        }
    }

    /// Takes the files that were dropped.
    pub(super) fn drop_files(&mut self, files: &[PathBuf], cx: &mut Context<Self>) {
        self.is_target = false;
        match files {
            [file] => self.take(file.clone(), cx),
            _ => self.problem = Some("Drop one picture at a time.".into()),
        }
        cx.notify();
    }

    fn take(&mut self, file: PathBuf, cx: &mut Context<Self>) {
        let name = file.file_name().unwrap_or(file.as_os_str());
        let name = name.to_string_lossy().into_owned().into();
        self.chosen = Some((ScanSource::File(Some(file)), name));
        self.problem = None;
        cx.notify();
    }

    fn take_copied(&mut self, cx: &mut Context<Self>) {
        self.chosen = Some((ScanSource::Clipboard, "The copied picture".into()));
        self.problem = None;
        cx.notify();
    }

    fn choose(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let answer = scan::source::choose(cx).await;
            // Fails when the page is gone.
            let _ = this.update(cx, |this, cx| match answer {
                Ok(Some(file)) => this.take(file, cx),
                Ok(None) => {}
                Err(problem) => {
                    this.problem = Some(problem.into());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn perform(&mut self, act: Act, cx: &mut Context<Self>) {
        match act {
            Act::Read(wanted) => {
                if let Some((source, _)) = &self.chosen {
                    scan::begin(ScanJob::of(wanted, source.clone()), cx);
                }
            }
            Act::Choose => self.choose(cx),
            Act::Forget => {
                self.chosen = None;
                self.problem = None;
                cx.notify();
            }
        }
    }

    fn menu(this: &Entity<Self>, menu: PopupMenu) -> PopupMenu {
        Act::ALL.into_iter().fold(menu, |menu, act| {
            let menu = match act {
                Act::Choose => menu.separator(),
                _ => menu,
            };
            let item = PopupMenuItem::new(act.title());
            menu.item(does(this, item, move |area, _, cx| area.perform(act, cx)))
        })
    }

    fn button(&self, id: &'static str, act: Act, cx: &mut Context<Self>) -> Button {
        Button::new(id)
            .outline()
            .small()
            .named(act.title())
            .on_click(cx.listener(move |this, _, _, cx| this.perform(act, cx)))
    }

    fn render_chosen(&self, name: &SharedString, cx: &mut Context<Self>) -> AnyElement {
        let tokens = cx.tokens();
        let (quiet, ring) = (tokens.text_secondary, tokens.accent);
        let picture = div()
            .id("scan-picture")
            .role(Role::Group)
            .aria_label(format!("Picture: {name}"))
            .test_support()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(u(8.0))
            .p(u(12.0))
            .child(icon("image", 16.0, quiet))
            .child(
                div()
                    .flex_1()
                    .min_w(u(120.0))
                    .truncate()
                    .child(name.clone()),
            )
            .child(self.button("picture-text", Act::Read(Wanted::Text), cx))
            .child(self.button("picture-code", Act::Read(Wanted::Code), cx))
            .child(
                Button::new("forget-picture")
                    .ghost()
                    .small()
                    .icon(icon("x", 14.0, quiet))
                    .accessibility_label(Act::Forget.title())
                    .on_click(cx.listener(|this, _, _, cx| this.perform(Act::Forget, cx))),
            )
            .entry_menu_of(
                cx.weak_entity(),
                Some(&self.current),
                |area, window, cx| area.focus.focus(window, cx),
                |area, menu, _, _| Self::menu(area, menu),
            );
        // Around it, as the keys for the menu are passed on to what is inside.
        div()
            .track_focus(&self.focus)
            .entry_menus(&self.current)
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(ring.opacity(0.0))
            .focus_visible(move |style| style.border_color(ring))
            .child(picture)
            .into_any_element()
    }

    fn render_empty(&self, cx: &mut Context<Self>) -> AnyElement {
        let quiet = cx.tokens().text_secondary;
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(u(8.0))
            .p(u(12.0))
            .child(icon("image-up", 16.0, quiet))
            .child(
                div()
                    .flex_1()
                    .min_w(u(120.0))
                    .text_color(quiet)
                    .child("Drop a picture here"),
            )
            .child(
                Button::new("choose-picture")
                    .outline()
                    .small()
                    .named("Choose a Picture\u{2026}")
                    .on_click(cx.listener(|this, _, _, cx| this.choose(cx))),
            )
            .child(
                Button::new("copied-picture")
                    .outline()
                    .small()
                    .named("Use the Copied Picture")
                    .on_click(cx.listener(|this, _, _, cx| this.take_copied(cx))),
            )
            .into_any_element()
    }
}

impl Render for PictureArea {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The end of a drag outside of the window is not told.
        let is_target = self.is_target && cx.has_active_drag();
        let content = match self.chosen.clone() {
            Some((_, name)) => self.render_chosen(&name, cx),
            None => self.render_empty(cx),
        };
        let tokens = cx.tokens();
        let (warning, small) = (tokens.warning, u(text::SMALL));
        let problem = self.problem.clone().map(|problem| {
            div()
                .id("scan-picture-problem")
                .role(Role::Alert)
                .aria_label(problem.clone())
                .test_support()
                .flex()
                .items_center()
                .gap(u(ICON_GAP))
                .pt(u(8.0))
                .text_size(small)
                .child(icon("triangle-alert", 14.0, warning))
                .child(problem)
        });
        div()
            .flex_none()
            .pb(u(16.0))
            .child(SectionHeader::new("From a picture"))
            .child(
                div()
                    .mx(u(ROW_INSET))
                    .child(
                        div()
                            .id("scan-drop")
                            .test_support()
                            .rounded(px(radius::CONTROL))
                            .border_1()
                            .border_dashed()
                            .border_color(tokens.outline)
                            .when(is_target, |this| {
                                this.border_color(tokens.accent).bg(tokens.raised)
                            })
                            .child(content),
                    )
                    .children(problem),
            )
    }
}
