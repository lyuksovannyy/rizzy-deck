//! What is selected in the list: an extension with everything it adds and may do.

use super::list::{is_icon, picture};
use super::settings::SettingsView;
use super::{
    Choice, ExtensionsPage, LIST_CONTEXT, Listed, OpenSelected, button, button_text, can_toggle,
};
use crate::services::{Request, Services, sentence};
use crate::theme::{ActiveTokens as _, radius, u};
use crate::ui::{
    ActionTooltip as _, ICON_GAP, Keycaps, ROW_INSET, SectionHeader, does, icon, keyed_item,
};
use deck_core::command::{CommandId, Invocation};
use deck_ext::api::PaletteRow;
use deck_ext::manifest::{CommandAction, CommandSpec, PaletteItem, RowAction};
use deck_ext::{Capabilities, ExtensionRow, ExtensionState, Manifest, Target};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::DialogButtonProps;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Sizable as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

/// How much of a reason is shown: a compiler's message can be long.
const REASON_LINES: usize = 12;
/// Lines longer than this are hard to read.
const WIDEST: f32 = 720.0;

/// Something that needs attention, above the rest.
pub(super) struct Note {
    pub id: &'static str,
    pub icon: &'static str,
    pub color: Hsla,
    pub title: SharedString,
    pub text: SharedString,
    pub action: Option<AnyElement>,
}

impl Note {
    pub(super) fn render(self, cx: &App) -> AnyElement {
        let tokens = cx.tokens();
        div()
            .id(self.id)
            .role(Role::Alert)
            .aria_label(format!("{} {}", self.title, self.text))
            .test_support()
            .px(u(12.0))
            .py(u(8.0))
            .flex()
            .items_start()
            .gap(u(ICON_GAP))
            .rounded(px(radius::CONTROL))
            .bg(tokens.raised)
            .child(
                div()
                    .h(u(20.0))
                    .flex()
                    .items_center()
                    .child(icon(self.icon, 16.0, self.color)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(self.title)
                    .when(!self.text.is_empty(), |this| {
                        this.child(div().text_color(tokens.text_secondary).child(self.text))
                    }),
            )
            .children(self.action.map(|action| div().flex_none().child(action)))
            .into_any_element()
    }
}

/// Whether the rows of a section show icons: only when one of them has an icon other than the
/// extension's, which is above them all already.
fn has_icons<'a>(manifest: &Manifest, icons: impl IntoIterator<Item = Option<&'a str>>) -> bool {
    let mut own = icons.into_iter().flatten();
    own.any(|name| manifest.icon.as_deref() != Some(name) && is_icon(name))
}

/// A line about something the extension adds, with what can be done with it at the end. `picture`
/// is the icon, or `None` in a section [without icons](has_icons).
fn contribution(
    id: String,
    picture: Option<Option<&str>>,
    title: &str,
    subtitle: &str,
    trailing: impl IntoElement,
    cx: &App,
) -> AnyElement {
    let tokens = cx.tokens();
    div()
        .id(SharedString::from(id))
        .test_support()
        .min_h(u(36.0))
        .flex()
        .items_center()
        .gap(u(ICON_GAP))
        .px(u(ROW_INSET))
        .children(picture.map(|name| match name.filter(|name| is_icon(name)) {
            Some(name) => icon(name, 16.0, tokens.text_secondary).into_any_element(),
            // As wide, so that the titles stay in line.
            None => div().size(u(16.0)).flex_none().into_any_element(),
        }))
        .child(
            // One line high: a subtitle without room wraps to the second, out of sight.
            div()
                .flex_1()
                .min_w_0()
                .h(u(20.0))
                .overflow_hidden()
                .flex()
                .flex_wrap()
                .content_start()
                .gap_x(u(ICON_GAP))
                .child(div().max_w_full().truncate().child(title.to_owned()))
                .when(!subtitle.is_empty(), |this| {
                    this.child(
                        div()
                            .flex_1()
                            .min_w(u(64.0))
                            .truncate()
                            .text_color(tokens.text_tertiary)
                            .child(subtitle.to_owned()),
                    )
                }),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(u(8.0))
                .child(trailing),
        )
        .into_any_element()
}

pub(super) fn section(title: impl Into<SharedString>) -> AnyElement {
    div()
        .pt(u(12.0))
        .child(SectionHeader::new(title))
        .into_any_element()
}

/// Lines of text that stand on their own, such as what an extension may do.
pub(super) fn lines(lines: impl IntoIterator<Item = SharedString>, color: Hsla) -> AnyElement {
    div()
        .px(u(ROW_INSET))
        .py(u(4.0))
        .flex()
        .flex_col()
        .gap(u(4.0))
        .text_color(color)
        .children(lines)
        .into_any_element()
}

/// What these capabilities allow, with commands by their titles.
pub(super) fn abilities(capabilities: &Capabilities, cx: &App) -> Vec<SharedString> {
    let commands = &Services::global(cx).commands;
    let name = |pattern: &str| match pattern.strip_suffix(".*") {
        None => commands.get(pattern).map(|command| command.title),
        Some(prefix) => {
            let all = commands.list();
            let mut groups = all
                .iter()
                .filter(|command| command.id.is_under(prefix))
                .map(|command| command.category.as_str());
            let group = groups.next().filter(|group| !group.is_empty())?;
            // One name has to say it all.
            groups.all(|other| other == group).then(|| group.to_owned())
        }
    };
    let described = capabilities.describe_with(name).into_iter();
    described.map(Into::into).collect()
}

/// What the extension may do, in plain words.
pub(super) fn permissions(manifest: &Manifest, cx: &App) -> AnyElement {
    let tokens = cx.tokens();
    let mut may = abilities(&manifest.capabilities, cx);
    let color = if may.is_empty() {
        may.push("Nothing outside its own pages and settings.".into());
        tokens.text_secondary
    } else {
        tokens.text
    };
    lines(may, color)
}

/// "Version 1.0.0 by somebody".
pub(super) fn byline(manifest: &Manifest) -> String {
    if manifest.author.is_empty() {
        format!("Version {}", manifest.version)
    } else {
        format!("Version {} by {}", manifest.version, manifest.author)
    }
}

/// The prefixes in quotes: "#", "rgb(" or "hsl(".
fn any_of(prefixes: &[String]) -> String {
    let quoted: Vec<_> = prefixes
        .iter()
        .map(|prefix| format!("\u{201c}{prefix}\u{201d}"))
        .collect();
    match quoted.as_slice() {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} or {last}", rest.join(", ")),
    }
}

/// The last error of an extension as a sentence, and whether there were too many before it.
fn last_error(error: &str) -> (String, bool) {
    // How the host says that it stopped the extension for good reason.
    let last = error
        .split_once("too many errors; the last:")
        .map(|(_, last)| last);
    let first = last.unwrap_or(error).trim().lines().next();
    let text = first.unwrap_or_default();
    let text = text.strip_prefix("Error:").unwrap_or(text);
    (sentence(text), last.is_some())
}

/// What choosing a palette row does, as a button says it.
fn verb(action: &RowAction) -> &'static str {
    match action {
        RowAction::Page { .. } | RowAction::Panel { .. } => "Open",
        RowAction::Copy { .. } => "Copy",
        RowAction::OpenUrl { .. } => "Open in browser",
        RowAction::Event { .. } | RowAction::Command { .. } => "Run",
    }
}

impl ExtensionsPage {
    /// The right side of the page, or all of it where there is no room for the list.
    pub(super) fn render_detail(
        &mut self,
        stacked: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let content = if self.review.is_some() {
            self.render_review(cx)
        } else {
            let selected = self.selected.clone();
            let listed = selected.extension().and_then(|id| self.find(id)).cloned();
            match listed {
                Some(listed) => self.render_extension_detail(&listed, window, cx),
                None if selected == Choice::Developer => self.render_developer(cx),
                None => self.render_installing(cx).into_iter().collect(),
            }
        };
        let tokens = cx.tokens();
        let back = (stacked && self.review.is_none()).then(|| {
            div().flex().px(u(4.0)).pb(u(12.0)).child(
                Button::new("back")
                    .ghost()
                    .small()
                    .icon(icon("arrow-left", 14.0, tokens.text_secondary))
                    .accessibility_label("All extensions")
                    .child(button_text("All extensions".into()))
                    .on_click(cx.listener(|this, _, window, cx| this.back(window, cx))),
            )
        });
        div()
            .size_full()
            .relative()
            .child(
                div()
                    .id("extension-detail")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .px(u(8.0))
                    .pt(u(if stacked { 8.0 } else { 16.0 }))
                    .pb(u(24.0))
                    .child(
                        div()
                            .max_w(u(WIDEST))
                            .flex()
                            .flex_col()
                            .children(back)
                            .children(content),
                    ),
            )
            .vertical_scrollbar(&self.scroll)
            .into_any_element()
    }

    /// What is being installed, while it is not in the list.
    fn render_installing(&self, cx: &App) -> Option<AnyElement> {
        let (id, name) = self.installing.as_ref()?;
        if self.selected.extension() != Some(id) {
            return None;
        }
        let tokens = cx.tokens();
        let head = div()
            .id("installing")
            .role(Role::Status)
            .aria_label(format!("Installing {name}"))
            .test_support()
            .px(u(ROW_INSET))
            .flex()
            .items_center()
            .gap(u(ICON_GAP))
            .child(
                div()
                    .size(u(24.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Spinner::new().color(tokens.text_secondary)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name.clone()),
                    )
                    .child(
                        div()
                            .text_color(tokens.text_tertiary)
                            .child("Installing\u{2026}"),
                    ),
            );
        Some(head.into_any_element())
    }

    /// What went wrong with what is shown.
    pub(super) fn render_problem(&self, cx: &App) -> Option<AnyElement> {
        let (choice, text) = self.problem.as_ref()?;
        (*choice == self.selected).then(|| {
            Note {
                id: "problem",
                icon: "circle-alert",
                color: cx.tokens().danger,
                title: text.clone(),
                text: SharedString::default(),
                action: None,
            }
            .render(cx)
        })
    }

    fn render_extension_detail(
        &mut self,
        listed: &Listed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let id = listed.info.id.clone();
        let enabled = listed.info.state == ExtensionState::Enabled;
        let mut rows = vec![self.render_head(listed, cx)];
        let Some(manifest) = listed.info.manifest.clone() else {
            return rows;
        };

        if !manifest.pages.is_empty() {
            rows.push(section("Pages"));
        }
        let icons = has_icons(&manifest, manifest.pages.iter().map(|p| p.icon.as_deref()));
        for (index, page) in manifest.pages.iter().enumerate() {
            let target = Target::page(&id, &page.id);
            let open = button(SharedString::from(format!("open-{}", page.id)), "Open")
                .accessibility_label(format!("Open {}", page.title))
                .disabled(!enabled)
                .when(index == 0, |this| {
                    let what = "Open the page, from the list";
                    this.tooltip_with_keys(what, &OpenSelected, LIST_CONTEXT, cx)
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open(target.clone(), window, cx);
                }));
            let row = format!("page-{}", page.id);
            rows.push(contribution(
                row,
                icons.then_some(page.icon.as_deref()),
                &page.title,
                "",
                open,
                cx,
            ));
        }
        self.render_palette(&manifest, enabled, &mut rows, cx);
        if !manifest.commands.is_empty() {
            rows.push(section("Commands"));
        }
        let icons = has_icons(
            &manifest,
            manifest.commands.iter().map(|c| c.icon.as_deref()),
        );
        for command in &manifest.commands {
            rows.push(self.render_command(&manifest, command, icons, enabled, cx));
        }
        if !manifest.settings.is_empty() {
            rows.push(section("Settings"));
            if enabled {
                let settings = self.settings.take().filter(|view| view.is_of(&manifest));
                let settings =
                    settings.unwrap_or_else(|| SettingsView::new(manifest.clone(), window, cx));
                rows.extend(settings.render(cx));
                self.settings = Some(settings);
            } else {
                let text = "Enable the extension to see and change them.".into();
                rows.push(lines([text], cx.tokens().text_secondary));
            }
        }
        rows.push(section("Permissions"));
        rows.push(permissions(&manifest, cx));
        rows
    }

    fn render_head(&self, listed: &Listed, cx: &mut Context<Self>) -> AnyElement {
        let info = &listed.info;
        let id = info.id.clone();
        let name = SharedString::from(info.name().to_owned());
        let choice = Choice::Extension(id.clone());
        let busy = self.busy.contains(&choice);
        let slow = self.slow.contains(&choice);
        let notes = [self.render_problem(cx), self.render_state(listed, cx)];
        let tokens = cx.tokens();
        let on = info.state == ExtensionState::Enabled;
        let (manifest, builtin) = (info.manifest.as_deref(), info.is_builtin());
        let mut about =
            manifest.map_or_else(|| format!("In the folder \u{201c}{id}\u{201d}"), byline);
        if builtin {
            about.push_str(", built in");
        }
        let toggle = {
            let id = id.clone();
            Switch::new("enabled")
                .checked(on)
                .tooltip(if on {
                    "Turn off. In the list, press Space"
                } else {
                    "Turn on. In the list, press Space"
                })
                .disabled(busy || !can_toggle(&info.state))
                .accessibility_label(format!("Enable {name}"))
                .on_change(cx.listener(move |this, on: &bool, window, cx| {
                    this.set_enabled(&id, *on, window, cx);
                }))
        };
        let reload = button("reload", RELOAD)
            .disabled(busy)
            .on_click(cx.listener(|this, _, window, cx| this.reload(window, cx)));
        let folder = info.dir.clone().map(|dir| {
            button("open-folder", FOLDER).on_click(cx.listener(move |this, _, _, cx| {
                this.open_path(dir.clone(), false, cx);
            }))
        });
        let uninstall = (!builtin).then(|| {
            let (id, name) = (id.clone(), name.clone());
            button("uninstall", UNINSTALL)
                .disabled(busy)
                .text_color(tokens.danger)
                .on_click(cx.listener(move |_, _, window, cx| {
                    confirm_uninstall(id.clone(), name.clone(), window, cx);
                }))
        });
        div()
            .px(u(ROW_INSET))
            .flex()
            .flex_col()
            .gap(u(12.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(u(ICON_GAP))
                    .child(picture(info, 24.0, tokens.text))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(name.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_color(tokens.text_tertiary)
                                    .child(about),
                            ),
                    )
                    .children(slow.then(|| {
                        div()
                            .id("busy")
                            .role(Role::Status)
                            .aria_label("Working")
                            .test_support()
                            .flex_none()
                            .child(Spinner::new().color(tokens.text_secondary))
                    }))
                    .child(toggle),
            )
            .children(
                manifest
                    .filter(|manifest| !manifest.description.is_empty())
                    .map(|manifest| {
                        div()
                            .text_color(tokens.text_secondary)
                            .child(manifest.description.clone())
                    }),
            )
            .children(notes.into_iter().flatten())
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(u(8.0))
                    .child(reload)
                    .children(folder)
                    .children(uninstall),
            )
            .into_any_element()
    }

    /// Why the extension does not do what it should, if it does not.
    fn render_state(&self, listed: &Listed, cx: &mut Context<Self>) -> Option<AnyElement> {
        let tokens = cx.tokens();
        let health = &listed.health;
        let note = match &listed.info.state {
            ExtensionState::Broken(reason) => {
                let lines: Vec<_> = reason.lines().take(REASON_LINES).collect();
                let mut text = sentence(&lines.join("\n"));
                if listed.info.manifest.is_none() {
                    text.push_str(" Correct the file, then choose Reload.");
                }
                Note {
                    id: "broken",
                    icon: "circle-alert",
                    color: tokens.danger,
                    title: "This extension cannot run".into(),
                    text: text.into(),
                    action: None,
                }
            }
            ExtensionState::NeedsApproval => {
                let id = listed.info.id.clone();
                let review = button("review", "Review\u{2026}").on_click(
                    cx.listener(move |this, _, window, cx| this.set_enabled(&id, true, window, cx)),
                );
                Note {
                    id: "needs-approval",
                    icon: "triangle-alert",
                    color: tokens.warning,
                    title: "It changed and asks for more permissions".into(),
                    text: "It stays off until you allow them.".into(),
                    action: Some(review.into_any_element()),
                }
            }
            ExtensionState::Enabled => {
                let error = health.last_error.as_ref()?;
                let (error, repeated) = last_error(error);
                let rests = health.rests_for.is_some();
                let title = match (rests, repeated) {
                    (true, true) => "Paused after repeated errors",
                    (true, false) => "Paused after an error",
                    (false, _) => "An error in the background",
                };
                let text = if rests {
                    format!("Last error: {error} It can run again in a few seconds.")
                } else {
                    error
                };
                let id = listed.info.id.clone();
                // While it is paused, that is still going on.
                let dismiss = (!rests).then(|| {
                    button("dismiss-error", "Dismiss")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let Ok(host) = Services::global(cx).extensions.host() {
                                host.dismiss_error(&id);
                            }
                            this.refresh(cx);
                            this.focus_content(window, cx);
                        }))
                        .into_any_element()
                });
                Note {
                    id: if rests { "paused" } else { "failed" },
                    icon: "circle-alert",
                    color: tokens.danger,
                    title: title.into(),
                    text: text.into(),
                    action: dismiss,
                }
            }
            ExtensionState::Disabled => return None,
        };
        Some(note.render(cx))
    }

    fn render_palette(
        &self,
        manifest: &Arc<Manifest>,
        enabled: bool,
        rows: &mut Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) {
        let palette = &manifest.palette;
        let asks = manifest.capabilities.palette;
        if palette.items.is_empty() && !asks {
            return;
        }
        rows.push(section("In the palette"));
        let icons = has_icons(manifest, palette.items.iter().map(|i| i.icon.as_deref()));
        for item in &palette.items {
            let (owner, chosen) = (manifest.clone(), item.clone());
            let run = button(
                SharedString::from(format!("item-{}", item.id)),
                verb(&item.action),
            )
            .accessibility_label(format!("{} {}", verb(&item.action), item.title))
            .disabled(!enabled)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.activate(&owner, &chosen, cx);
            }));
            let id = format!("palette-{}", item.id);
            let icon = icons.then_some(item.icon.as_deref());
            rows.push(contribution(id, icon, &item.title, &item.subtitle, run, cx));
        }
        if asks {
            let text = if palette.prefixes.is_empty() {
                "Answers whatever you type in the palette.".to_owned()
            } else {
                format!(
                    "Answers what you type in the palette after {}.",
                    any_of(&palette.prefixes)
                )
            };
            rows.push(lines([text.into()], cx.tokens().text_secondary));
        }
    }

    /// Does what choosing this row in the palette does.
    fn activate(&mut self, manifest: &Manifest, item: &PaletteItem, cx: &mut Context<Self>) {
        let row = ExtensionRow {
            extension: manifest.id.clone(),
            extension_name: manifest.name.clone(),
            row: PaletteRow {
                id: item.id.clone(),
                title: item.title.clone(),
                subtitle: item.subtitle.clone(),
                icon: item.icon.clone(),
                action: item.action.clone(),
            },
            matched: None,
        };
        self.problem = Services::global(cx)
            .extensions
            .run(&row)
            .err()
            .map(|error| (self.selected.clone(), sentence(&error).into()));
        cx.notify();
    }

    fn render_command(
        &self,
        manifest: &Manifest,
        command: &CommandSpec,
        icons: bool,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = format!("{}.{}", manifest.command_prefix(), command.id);
        let shortcut = Services::global(cx)
            .shortcuts
            .of(&CommandId::new(id.as_str()));
        let opens = !matches!(command.action, CommandAction::Event);
        let run = button(SharedString::from(format!("run-{}", command.id)), "Run")
            .accessibility_label(if opens {
                command.title.clone()
            } else {
                format!("Run {}", command.title)
            })
            .disabled(!enabled)
            .on_click(move |_, _, cx| {
                // Tells the user itself when it fails.
                Services::global(cx).request(Request::Invoke(Invocation::new(id.as_str())));
            });
        let trailing = div()
            .flex()
            .items_center()
            .gap(u(8.0))
            .children(shortcut.map(Keycaps::new))
            .child(run);
        contribution(
            format!("command-{}", command.id),
            icons.then_some(command.icon.as_deref()),
            &command.title,
            &command.subtitle,
            trailing,
            cx,
        )
    }

    fn uninstall(&mut self, id: &str, data: bool, cx: &mut Context<Self>) {
        self.settings = None;
        let named = id.to_owned();
        self.work(id, "uninstalled", cx, move |host| {
            host.uninstall(&named, data)
        });
    }
}

const RELOAD: &str = "Reload";
const FOLDER: &str = "Open folder";
const UNINSTALL: &str = "Uninstall\u{2026}";

/// What can be done with an extension of the list, as in its detail.
pub(super) fn extension_menu(
    menu: PopupMenu,
    page: &Entity<ExtensionsPage>,
    id: &str,
    cx: &App,
) -> PopupMenu {
    let this = page.read(cx);
    let Some(info) = this.find(id).map(|listed| listed.info.clone()) else {
        return menu;
    };
    let busy = this.busy.contains(&Choice::Extension(id.to_owned()));
    let on = info.state == ExtensionState::Enabled;
    let toggle = keyed_item(if on { "Turn off" } else { "Turn on" }, "Space");
    let toggle = toggle.disabled(busy || !can_toggle(&info.state));
    let of = id.to_owned();
    let menu = menu
        .item(does(page, toggle, move |this, window, cx| {
            this.set_enabled(&of, !on, window, cx);
        }))
        .item(does(
            page,
            PopupMenuItem::new(RELOAD).disabled(busy),
            // It is the selected one.
            |this, window, cx| this.reload(window, cx),
        ));
    let menu = match info.dir.clone() {
        Some(dir) => menu.item(does(
            page,
            PopupMenuItem::new(FOLDER),
            move |this, _, cx| this.open_path(dir.clone(), false, cx),
        )),
        None => menu,
    };
    if info.is_builtin() {
        return menu;
    }
    let (of, name) = (id.to_owned(), SharedString::from(info.name().to_owned()));
    let uninstall = PopupMenuItem::new(UNINSTALL).danger().disabled(busy);
    menu.separator()
        .item(does(page, uninstall, move |_, window, cx| {
            confirm_uninstall(of.clone(), name.clone(), window, cx);
        }))
}

/// Asks before an extension is removed, and whether what it kept goes, too.
fn confirm_uninstall(
    id: String,
    name: SharedString,
    window: &mut Window,
    cx: &mut Context<ExtensionsPage>,
) {
    let page = cx.weak_entity();
    let data = Rc::new(Cell::new(false));
    window.open_alert_dialog(cx, move |alert, _, _| {
        let (page, id) = (page.clone(), id.clone());
        let (chosen, checked) = (data.clone(), data.clone());
        alert
            .title(format!("Uninstall {name}?"))
            .description("Its pages, commands and palette results go away.")
            .child(
                Checkbox::new("delete-data")
                    .label("Also delete its settings and what it saved")
                    .checked(checked.get())
                    .on_change(move |on, window, _| {
                        checked.set(*on);
                        window.refresh();
                    }),
            )
            .button_props(
                DialogButtonProps::default()
                    .show_cancel(true)
                    .cancel_text("Cancel")
                    .ok_text("Uninstall")
                    .ok_variant(ButtonVariant::Danger),
            )
            .on_ok(move |_, _, cx| {
                // Fails when the window is closing.
                let _ = page.update(cx, |page, cx| page.uninstall(&id, chosen.get(), cx));
                true
            })
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn prefixes_read_like_a_sentence() {
        let list =
            |items: &[&str]| any_of(&items.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>());
        assert_eq!(
            list(&["#", "rgb(", "hsl("]),
            "\u{201c}#\u{201d}, \u{201c}rgb(\u{201d} or \u{201c}hsl(\u{201d}"
        );
        assert_eq!(list(&["#"]), "\u{201c}#\u{201d}");
    }

    #[test]
    fn errors_are_told_without_the_words_of_the_engine() {
        let stopped = "stopped after too many errors; the last: Error: no answer\n  at App.tsx:1";
        assert_eq!(last_error(stopped), ("No answer.".to_owned(), true));
        assert_eq!(last_error("it broke"), ("It broke.".to_owned(), false));
    }

    #[test]
    fn icons_are_shown_when_they_tell_something() {
        let manifest = Manifest::parse(deck_ext::color_tools::BUILT_IN.manifest).unwrap();
        let own = manifest.icon.as_deref();
        assert!(!has_icons(&manifest, [own, None]));
        assert!(!has_icons(&manifest, [Some("no-such-icon")]));
        assert!(has_icons(&manifest, [own, Some("map")]));
    }
}
