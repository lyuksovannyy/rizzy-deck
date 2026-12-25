//! The sources of the scene from the top to the bottom, and the list of what can be added.

use super::geometry::Rect;
use super::studio::DragLabel;
use super::text::{free_name, item_name, kind_icon, source_icon, source_kind};
use super::widgets::{Titled as _, hint, icon_button, line, problem};
use super::{RecorderPage, Tab};
use crate::services::{Media, MediaSource};
use crate::theme::{ActiveTokens as _, radius, u};
use crate::ui::{ListRow, ROW_INSET, SectionHeader, icon};
use deck_capture::PickTarget;
use deck_core::color::Rgb;
use deck_core::media::SourceKind;
use deck_recorder::{FrameRate, ItemId, SceneItem, SourceSpec, TestPattern, TextSource};
use deck_sunbird::Status;
use deck_sunbird::protocol::{SourceType, TapState, parse_source_id};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::avatar::Avatar;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// How to get the plugin. It is never installed for the user.
pub const PLUGIN_HINT: &str = "Run sunbird-plugin/scripts/install.sh from rizzy-deck's folder, \
    reload the plugins in Discord, and allow \u{201c}Rizzy Deck Passthrough\u{201d} to run native \
    code.";

/// An item that is dragged to another place.
#[derive(Clone)]
struct DraggedItem(ItemId, SharedString);

/// Where a new item goes.
#[derive(Clone, Copy)]
enum Place {
    /// All of the canvas.
    Full,
    /// A small picture in the corner.
    Corner,
    /// The middle.
    Middle,
}

impl RecorderPage {
    pub(super) fn render_sources(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.adding {
            return self.render_add_source(cx);
        }
        let items: Vec<SceneItem> = self
            .scene()
            .map(|scene| scene.items.iter().rev().cloned().collect())
            .unwrap_or_default();
        let count = items.len();
        let rows: Vec<AnyElement> = items
            .iter()
            .enumerate()
            .map(|(row, item)| self.render_item(item, count - 1 - row, count, cx))
            .collect();
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .h(u(40.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .pl(u(ROW_INSET))
                    .pr(u(8.0))
                    .child(
                        div()
                            .text_color(cx.tokens().text_secondary)
                            .child("Top to bottom"),
                    )
                    .child(
                        Button::new("add-source")
                            .outline()
                            .small()
                            .icon(icon("plus", 14.0, cx.tokens().text_secondary))
                            .title("Add source")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.media().refresh();
                                this.adding = true;
                                this.sync_stage(cx);
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .id("items")
                    .role(Role::ListBox)
                    .aria_label("Sources of this scene")
                    .flex()
                    .flex_col()
                    .gap(u(2.0))
                    .px(u(4.0))
                    .pb(u(8.0))
                    .children(rows),
            )
            .when(count == 0, |this| {
                this.child(hint(
                    "Nothing here yet. The first source in this list covers the ones below it.",
                    cx,
                ))
            })
            .into_any_element()
    }

    /// A source. `index` counts from the bottom, as in the scene.
    fn render_item(
        &self,
        item: &SceneItem,
        index: usize,
        count: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = cx.tokens();
        let accent = tokens.accent;
        let name = SharedString::from(item_name(item));
        let id = item.id.clone();
        let is_selected = self.selected.as_ref() == Some(&item.id);
        let error = self
            .statuses
            .get(&item.id)
            .filter(|_| item.visible)
            .and_then(|status| status.error.as_ref());
        let dragged = DraggedItem(id.clone(), name.clone());
        let page = cx.weak_entity();
        let (visible, locked) = (item.visible, item.locked);
        let toggle = |button: &'static str,
                      on: bool,
                      names: (&'static str, &'static str),
                      labels: (&'static str, &'static str),
                      change: fn(&mut SceneItem)| {
            let id = id.clone();
            let label = if on { labels.0 } else { labels.1 };
            Button::new(button)
                .ghost()
                .xsmall()
                .icon(icon(
                    if on { names.0 } else { names.1 },
                    14.0,
                    if on {
                        tokens.text_tertiary
                    } else {
                        tokens.text
                    },
                ))
                .tooltip(label)
                .accessibility_label(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.edit_item(&id, change, cx);
                }))
        };
        let trailing = div()
            .flex()
            .items_center()
            .gap(u(2.0))
            .when(error.is_some(), |this| {
                this.child(icon("triangle-alert", 14.0, tokens.danger))
            })
            .child(toggle(
                "lock",
                !locked,
                ("lock-open", "lock"),
                ("Lock", "Unlock"),
                |item| item.locked = !item.locked,
            ))
            .child(toggle(
                "eye",
                visible,
                ("eye", "eye-off"),
                ("Hide", "Show"),
                |item| item.visible = !item.visible,
            ));
        let on_click = id.clone();
        let on_key = id.clone();
        div()
            .id(SharedString::from(format!("item-{name}")))
            .test_support()
            .rounded(px(radius::CONTROL))
            .border_1()
            .border_color(tokens.accent.opacity(0.0))
            .when(!visible, |this| this.opacity(0.6))
            .on_drag(dragged, |dragged, _, _, cx| {
                cx.new(|_| DragLabel(dragged.1.clone()))
            })
            .drag_over::<DraggedItem>(move |style, _, _, _| style.border_color(accent))
            .on_drop(cx.listener(move |this, dragged: &DraggedItem, _, cx| {
                this.move_item(&dragged.0, index, cx);
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                let keys = &event.keystroke;
                match (keys.key.as_str(), keys.modifiers.alt) {
                    ("up", true) => this.move_item(&on_key, index + 1, cx),
                    ("down", true) => this.move_item(&on_key, index.saturating_sub(1), cx),
                    ("up", false) => this.step_item(1, cx),
                    ("down", false) => this.step_item(-1, cx),
                    ("delete" | "backspace", false) => this.remove_item(&on_key, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(
                ListRow::new("row", name)
                    .icon(source_icon(&item.source))
                    .height(32.0)
                    .tab_stop()
                    .selected(is_selected)
                    .position(count - 1 - index, count)
                    .trailing(trailing)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select(Some(on_click.clone()), cx);
                    })),
            )
            .context_menu(move |menu, _, _| item_menu(menu, &page, &id, index, count, locked))
            .into_any_element()
    }

    fn step_item(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some(scene) = self.scene() else { return };
        let mut items = scene.items.iter();
        let at = items.position(|item| Some(&item.id) == self.selected.as_ref());
        let next = at.map_or(scene.items.len() as isize - 1, |at| at as isize + by);
        if let Ok(next) = usize::try_from(next)
            && let Some(item) = scene.items.get(next)
        {
            let id = item.id.clone();
            self.select(Some(id), cx);
        }
    }

    /// Puts an item at a place, counted from the bottom.
    pub(super) fn move_item(&mut self, id: &ItemId, to: usize, cx: &mut Context<Self>) {
        self.edit_scene(
            |scene| {
                if let Some(from) = scene.items.iter().position(|item| item.id == *id) {
                    let item = scene.items.remove(from);
                    scene.items.insert(to.min(scene.items.len()), item);
                }
            },
            cx,
        );
    }

    pub(super) fn remove_item(&mut self, id: &ItemId, cx: &mut Context<Self>) {
        let mut gone = None;
        self.edit_scene(
            |scene| {
                if let Some(at) = scene.items.iter().position(|item| item.id == *id) {
                    gone = Some(scene.items.remove(at));
                }
            },
            cx,
        );
        if let Some(item) = gone {
            self.unshaped.remove(&item.id);
            self.forget_choice(&item.source);
        }
    }

    /// Copies the selected item, a little to the side.
    pub(super) fn duplicate_item(&mut self, cx: &mut Context<Self>) {
        let Some(item) = self.selected_item() else {
            return;
        };
        let mut copy = item.clone();
        copy.id = ItemId::unique();
        copy.locked = false;
        copy.position.x += 40.0;
        copy.position.y += 40.0;
        let names: Vec<String> = self.item_names();
        copy.name = free_name(&item_name(item), names.iter().map(String::as_str));
        let id = copy.id.clone();
        self.edit_scene(|scene| scene.items.push(copy), cx);
        self.select(Some(id), cx);
    }

    fn item_names(&self) -> Vec<String> {
        let items = self.scene().into_iter().flat_map(|scene| &scene.items);
        items.map(item_name).collect()
    }

    /// Adds a source on top and selects it.
    fn add_item(&mut self, source: SourceSpec, name: &str, place: Place, cx: &mut Context<Self>) {
        let Some(scene) = self.scene() else { return };
        let (width, height) = (scene.canvas.width as f32, scene.canvas.height as f32);
        let rect = match place {
            Place::Full => Rect::new(0.0, 0.0, width, height),
            Place::Corner => {
                let (across, margin) = ((width * 0.28).round(), (width * 0.02).round());
                let down = (across * 9.0 / 16.0).round();
                Rect::new(
                    width - across - margin,
                    height - down - margin,
                    across,
                    down,
                )
            }
            Place::Middle => Rect::new(width / 4.0, height / 4.0, width / 2.0, height / 2.0),
        };
        let names = self.item_names();
        let mut item = SceneItem::new(source, rect.x, rect.y, rect.width, rect.height);
        item.name = free_name(name, names.iter().map(String::as_str));
        if let SourceSpec::Display { id } | SourceSpec::Window { id, .. } = &item.source {
            self.asked.insert(id.clone());
        }
        let has_shape = matches!(
            item.source,
            SourceSpec::Color { .. } | SourceSpec::TestPattern { .. } | SourceSpec::Display { .. }
        );
        let id = item.id.clone();
        if !has_shape {
            self.unshaped.insert(id.clone());
        }
        self.adding = false;
        self.edit_scene(|scene| scene.items.push(item), cx);
        self.select(Some(id), cx);
    }

    /// Asks for a picture file and adds it.
    fn add_image(&mut self, cx: &mut Context<Self>) {
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose a picture".into()),
        });
        cx.spawn(async move |this, cx| {
            let result = answer.await;
            // Fails when the window was closed in the meantime.
            let _ = this.update(cx, |this, cx| match result {
                Ok(Ok(Some(paths))) => {
                    if let Some(path) = paths.into_iter().next() {
                        let name = path.file_name().unwrap_or_default();
                        let name = name.to_string_lossy().into_owned();
                        this.add_item(SourceSpec::Image { path }, &name, Place::Middle, cx);
                    }
                }
                Ok(Err(error)) => {
                    let notify = &this.services.notify;
                    notify.error("The file dialog could not be opened", error);
                }
                // Cancelled.
                Ok(Ok(None)) | Err(_) => {}
            });
        })
        .detach();
    }

    /// Everything that can be added to the scene.
    fn render_add_source(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let mut rows: Vec<AnyElement> = Vec::new();
        let captures: Vec<MediaSource> = self
            .listed
            .iter()
            .filter(|source| {
                matches!(
                    source.info.kind,
                    SourceKind::Display | SourceKind::Window | SourceKind::Camera
                )
            })
            .cloned()
            .collect();
        for (title, kind) in [
            ("Screens", SourceKind::Display),
            ("Windows", SourceKind::Window),
            ("Cameras", SourceKind::Camera),
        ] {
            let of_kind: Vec<_> = captures
                .iter()
                .filter(|source| source.info.kind == kind)
                .collect();
            if of_kind.is_empty() {
                continue;
            }
            rows.push(SectionHeader::new(title).into_any_element());
            for source in of_kind {
                rows.push(self.render_capture(source, cx));
            }
        }
        if !captures
            .iter()
            .any(|source| source.info.kind == SourceKind::Camera)
        {
            rows.push(SectionHeader::new("Cameras").into_any_element());
            rows.push(hint("No camera is connected.", cx).into_any_element());
        }
        rows.push(SectionHeader::new("Discord").into_any_element());
        rows.extend(self.render_people(cx));
        rows.push(SectionHeader::new("Other").into_any_element());
        let other =
            |id: &'static str, name: &'static str, icon: &'static str, about: &'static str| {
                ListRow::new(id, name)
                    .icon(icon)
                    .subtitle(about)
                    .height(32.0)
                    .tab_stop()
            };
        rows.push(
            other("add-image", "Image\u{2026}", "image", "PNG, JPEG, WebP")
                .on_click(cx.listener(|this, _, _, cx| this.add_image(cx)))
                .into_any_element(),
        );
        rows.push(
            other("add-text", "Text", "type", "")
                .on_click(cx.listener(|this, _, _, cx| {
                    let text = TextSource {
                        text: "Text".into(),
                        size: 96,
                        ..TextSource::default()
                    };
                    this.add_item(SourceSpec::Text(text), "Text", Place::Middle, cx);
                }))
                .into_any_element(),
        );
        rows.push(
            other("add-color", "Color", "palette", "A plain area")
                .on_click(cx.listener(|this, _, _, cx| {
                    let accent = crate::theme::to_rgb(cx.tokens().accent);
                    let source = SourceSpec::Color {
                        color: Rgb::new(accent.r, accent.g, accent.b),
                    };
                    this.add_item(source, "Color", Place::Middle, cx);
                }))
                .into_any_element(),
        );
        rows.push(
            other("add-pattern", "Test pattern", "tv-minimal", "Moving bars")
                .on_click(cx.listener(|this, _, _, cx| {
                    let source = SourceSpec::TestPattern {
                        pattern: TestPattern::Bars,
                        width: 1280,
                        height: 720,
                        fps: FrameRate::FPS_30,
                    };
                    this.add_item(source, "Test pattern", Place::Full, cx);
                }))
                .into_any_element(),
        );
        div()
            .id("add-source-list")
            .role(Role::Group)
            .aria_label("Add a source")
            .test_support()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.stop_adding(cx);
                    this.focus.focus(window, cx);
                }
            }))
            .flex()
            .flex_col()
            .child(
                div()
                    .h(u(40.0))
                    .flex()
                    .items_center()
                    .gap(u(4.0))
                    .px(u(8.0))
                    .child(
                        icon_button("add-back", "arrow-left", "Back to the sources", cx)
                            .on_click(cx.listener(|this, _, _, cx| this.stop_adding(cx))),
                    )
                    .child("Add a source"),
            )
            .child(line(cx))
            .child(div().flex().flex_col().px(u(4.0)).pb(u(8.0)).children(rows))
            .into_any_element()
    }

    fn stop_adding(&mut self, cx: &mut Context<Self>) {
        self.adding = false;
        self.sync_stage(cx);
        cx.notify();
    }

    fn render_capture(&self, source: &MediaSource, cx: &mut Context<Self>) -> AnyElement {
        let info = source.info.clone();
        let asks = Media::is_picker(&info.id);
        let title = if asks {
            // The list has only these two entries where the desktop does the choosing.
            match info.kind {
                SourceKind::Window => "Choose a window\u{2026}".to_owned(),
                _ => "Choose a screen\u{2026}".to_owned(),
            }
        } else {
            info.name.clone()
        };
        ListRow::new(SharedString::from(format!("add-{}", info.id)), title)
            .icon(kind_icon(info.kind))
            .when(!asks, |this| this.subtitle(info.detail.clone()))
            .height(32.0)
            .tab_stop()
            .on_click(cx.listener(move |this, _, _, cx| {
                let name = info.name.clone();
                let (spec, name, place) = match info.kind {
                    SourceKind::Window if asks => (
                        SourceSpec::Window {
                            id: Media::new_picker_id(PickTarget::Window),
                            title: String::new(),
                        },
                        "Window".into(),
                        Place::Full,
                    ),
                    SourceKind::Window => (
                        SourceSpec::Window {
                            id: info.id.clone(),
                            title: name.clone(),
                        },
                        name,
                        Place::Full,
                    ),
                    SourceKind::Camera => (
                        SourceSpec::Camera {
                            id: info.id.clone(),
                        },
                        name,
                        Place::Corner,
                    ),
                    _ if asks => (
                        SourceSpec::Display {
                            id: Media::new_picker_id(PickTarget::Display),
                        },
                        "Screen".into(),
                        Place::Full,
                    ),
                    _ => (
                        SourceSpec::Display {
                            id: info.id.clone(),
                        },
                        name,
                        Place::Full,
                    ),
                };
                this.add_item(spec, &name, place, cx);
            }))
            .into_any_element()
    }

    /// The cameras and streams of a call, or why there are none.
    fn render_people(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if let Some(explanation) = self.render_discord_problem(cx) {
            return vec![explanation];
        }
        if self.call.is_none() {
            let text = "Join a voice call in Discord. Its cameras and streams are listed here.";
            return vec![hint(text, cx).into_any_element()];
        }
        let tap = self.media().discord().tap().ok();
        let mut rows = Vec::new();
        if let Some(tap) = tap
            && matches!(
                tap.state,
                TapState::AudioOnly | TapState::NeedsRestart | TapState::Unsupported
            )
        {
            let text = match tap.state {
                TapState::NeedsRestart => {
                    "Discord has to be restarted before its pictures \
                                           can be shown."
                }
                TapState::AudioOnly => "Only voices can be had from this version of Discord.",
                _ => "This version of Discord is not supported by the plugin.",
            };
            let note = Some(SharedString::from(tap.message)).filter(|note| !note.is_empty());
            rows.push(problem("discord-tap", text, note, None, cx).into_any_element());
        }
        let people = self.people.clone();
        let mut any = false;
        for person in &people {
            let avatar = self.avatars.get(&person.avatar_url);
            for (kind, is_on) in [
                (SourceType::Camera, person.camera),
                (SourceType::Stream, person.streaming),
            ] {
                // The user's own camera and screen are better taken directly.
                if !is_on || person.is_self {
                    continue;
                }
                any = true;
                let (what, spec, place) = match kind {
                    SourceType::Camera => (
                        "camera",
                        SourceSpec::DiscordCamera {
                            user_id: person.user_id.clone(),
                        },
                        Place::Corner,
                    ),
                    _ => (
                        "stream",
                        SourceSpec::DiscordStream {
                            user_id: person.user_id.clone(),
                        },
                        Place::Full,
                    ),
                };
                let name = format!("{}\u{2019}s {what}", person.name);
                let title = name.clone();
                rows.push(person_row(
                    format!("add-discord-{}-{what}", person.user_id),
                    name,
                    &person.name,
                    avatar.clone(),
                    source_icon(&spec),
                    cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.add_item(spec.clone(), &title, place, cx);
                    }),
                    cx,
                ));
            }
        }
        if !any {
            let text = "Nobody in the call shares a camera or a screen right now.";
            rows.push(hint(text, cx).into_any_element());
        }
        rows
    }

    /// What keeps the sources of Discord away, if something does.
    pub(super) fn render_discord_problem(&self, cx: &App) -> Option<AnyElement> {
        let discord = self.media().discord();
        let (text, fix) = match discord.status() {
            Ok(Status::Connected { .. }) => return None,
            Ok(Status::Incompatible { message }) => (
                "The Sunbird plugin does not fit this version.".to_owned(),
                message,
            ),
            Ok(Status::Searching { .. }) => (
                "The Sunbird plugin is not connected, so nothing of a Discord call can be used."
                    .to_owned(),
                PLUGIN_HINT.to_owned(),
            ),
            Err(error) => (
                error.to_string(),
                "Turn on Discord sources in the settings.".to_owned(),
            ),
        };
        Some(problem("discord-problem", text, Some(fix.into()), None, cx).into_any_element())
    }

    /// Opens the page's list of things to add.
    pub fn open_add_source(&mut self, cx: &mut Context<Self>) {
        self.open_tab(Tab::Sources, cx);
        self.adding = true;
        self.sync_stage(cx);
    }

    /// Lets the user pick another screen or window for an item.
    pub(super) fn choose_again(&mut self, cx: &mut Context<Self>) {
        let Some(item) = self.selected_item() else {
            return;
        };
        let (id, old) = (item.id.clone(), item.source.clone());
        let new = match &old {
            SourceSpec::Display { .. } => SourceSpec::Display {
                id: Media::new_picker_id(PickTarget::Display),
            },
            SourceSpec::Window { .. } => SourceSpec::Window {
                id: Media::new_picker_id(PickTarget::Window),
                title: String::new(),
            },
            _ => return,
        };
        if let SourceSpec::Display { id } | SourceSpec::Window { id, .. } = &new {
            self.asked.insert(id.clone());
        }
        self.edit_item(&id, |item| item.source = new, cx);
        self.forget_choice(&old);
    }
}

/// A row with somebody's picture in place of the icon.
pub fn person_row(
    id: String,
    title: String,
    person: &str,
    avatar: Option<std::sync::Arc<RenderImage>>,
    kind: &'static str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let tokens = cx.tokens();
    let title = SharedString::from(title);
    div()
        .id(SharedString::from(id))
        .role(Role::Button)
        .aria_label(title.clone())
        .test_support()
        .tab_index(0)
        .h(u(32.0))
        .w_full()
        .flex()
        .items_center()
        .gap(u(8.0))
        .px(u(ROW_INSET - 2.0))
        .rounded(px(radius::CONTROL))
        .border_1()
        .border_color(tokens.accent.opacity(0.0))
        .focus_visible(|style| style.border_color(tokens.accent))
        .hover(|style| style.bg(tokens.hovered))
        .active(|style| style.bg(tokens.pressed))
        .child(person_picture(person, avatar))
        .child(div().flex_1().min_w_0().truncate().child(title))
        .child(icon(kind, 14.0, tokens.text_tertiary))
        .on_click(on_click)
        .into_any_element()
}

pub fn person_picture(name: &str, picture: Option<std::sync::Arc<RenderImage>>) -> Avatar {
    let avatar = Avatar::new().name(name.to_owned()).with_size(px(20.0));
    match picture {
        Some(picture) => avatar.src(picture),
        None => avatar,
    }
}

/// Whether a source of sound is a voice of a call.
pub fn is_voice(id: &str) -> bool {
    parse_source_id(id)
        .is_some_and(|(_, kind)| matches!(kind, SourceType::Voice | SourceType::Microphone))
}

fn item_menu(
    menu: PopupMenu,
    page: &WeakEntity<RecorderPage>,
    id: &ItemId,
    index: usize,
    count: usize,
    locked: bool,
) -> PopupMenu {
    let item =
        |title: &'static str,
         run: fn(&mut RecorderPage, &ItemId, usize, &mut Context<RecorderPage>)| {
            let (page, id) = (page.clone(), id.clone());
            PopupMenuItem::new(title).on_click(move |_, _, cx| {
                // Fails when the window is closing.
                let _ = page.update(cx, |page, cx| run(page, &id, index, cx));
            })
        };
    menu.item(item("Duplicate", |page, id, _, cx| {
        page.select(Some(id.clone()), cx);
        page.duplicate_item(cx);
    }))
    .item(item(
        if locked { "Unlock" } else { "Lock" },
        |page, id, _, cx| {
            page.edit_item(id, |item| item.locked = !item.locked, cx);
        },
    ))
    .separator()
    .item(
        item("Move up", |page, id, at, cx| page.move_item(id, at + 1, cx))
            .disabled(index + 1 >= count),
    )
    .item(
        item("Move down", |page, id, at, cx| {
            page.move_item(id, at.saturating_sub(1), cx);
        })
        .disabled(index == 0),
    )
    .item(
        item("Move to top", |page, id, _, cx| {
            page.move_item(id, usize::MAX, cx);
        })
        .disabled(index + 1 >= count),
    )
    .item(
        item("Move to bottom", |page, id, _, cx| {
            page.move_item(id, 0, cx)
        })
        .disabled(index == 0),
    )
    .separator()
    .item(item("Remove", |page, id, _, cx| page.remove_item(id, cx)).danger())
}

/// What the inspector says about an item under its name.
pub fn describe(item: &SceneItem, size: Option<(u32, u32)>) -> String {
    let kind = source_kind(&item.source);
    match size {
        Some((width, height)) => format!("{kind}, {width} \u{d7} {height}"),
        None => kind.to_owned(),
    }
}
