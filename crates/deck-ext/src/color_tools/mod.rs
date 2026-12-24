//! Color Tools, the example extension, as a Native Shell component in Rust.
//!
//! It uses everything an extension can add: a page, a panel, a command that opens the page and one
//! that runs in the background, palette rows for what is typed, a setting and storage.
//! `extensions/examples/color-tools-tsx` is a smaller one in TSX.

mod convert;

use std::time::Duration;

use deck_core::color::Rgb;
use nsh_core::Color;
use nsh_core::element::{AdaptiveColor, ClipboardWrite, Root};
use nsh_core::prelude::*;
use nsh_core::storage::Storage;
use serde_json::{Value, json};

use crate::api::{PaletteRow, client, event};
use crate::code::BuiltIn;
use crate::host::SurfaceKind;
use crate::manifest::RowAction;
use crate::widgets::{
    DeckButtonVariant, class, deck_button, deck_field, deck_row, deck_section, deck_swatch,
    deck_switch,
};
use convert::{FORMATS, contrast, formats, parse, steps};

/// Color Tools, for [`ExtensionHost::new`](crate::ExtensionHost::new).
pub const BUILT_IN: BuiltIn = BuiltIn {
    manifest: include_str!("manifest.json"),
    root: Root::of::<ColorTools>,
};

const SAVED: &str = "saved";
const MAX_SAVED: usize = 16;
const START: &str = "#22c55e";

/// The root: one component for the page, the panel and the background.
#[component]
pub fn ColorTools() -> impl IntoElement {
    let surface = client::surface();
    let uppercase = signal(uppercase(&client::settings()));
    client::on_settings(move |settings| uppercase.set(self::uppercase(settings)));
    match surface.kind {
        SurfaceKind::Background => {
            background(uppercase);
            view().into_element()
        }
        SurfaceKind::Panel => {
            let text = signal(start(&surface.params));
            view()
                .app_class(class("p-3 gap-3"))
                .child(color_field(text))
                .child(formats_section(text, uppercase))
                .into_element()
        }
        SurfaceKind::Page => page(signal(start(&surface.params)), uppercase).into_element(),
    }
}

fn uppercase(settings: &serde_json::Map<String, Value>) -> bool {
    settings.get("uppercase").and_then(Value::as_bool) == Some(true)
}

fn start(params: &Value) -> SharedString {
    params["color"].as_str().unwrap_or(START).to_owned().into()
}

fn pigment(color: Rgb) -> Color {
    Color::rgba(color.r, color.g, color.b, 255)
}

fn paint(color: Rgb) -> AdaptiveColor {
    pigment(color).into()
}

/// Answers commands and palette queries.
fn background(uppercase: Signal<bool>) {
    on_host_event(event::COMMAND, |data| {
        if data["id"] == "random" {
            let color = random();
            save(color);
            client::detach(async move {
                client::notify("Saved a random color", &color.to_hex()).await?;
                Ok(Value::Null)
            });
        }
    });
    client::on_palette_query(move |text| {
        parse(text).map_or_else(Vec::new, |color| palette_rows(color, uppercase.get()))
    });
}

fn palette_rows(color: Rgb, uppercase: bool) -> Vec<PaletteRow> {
    let row = |id: &str, title: String, subtitle: String, action| PaletteRow {
        id: id.to_owned(),
        title,
        subtitle,
        icon: Some("palette".to_owned()),
        action,
    };
    let mut rows: Vec<_> = FORMATS
        .iter()
        .zip(formats(color, uppercase))
        .map(|(name, text)| {
            let subtitle = format!("Copy {name}");
            row(name, text.clone(), subtitle, RowAction::Copy { text })
        })
        .collect();
    rows.push(row(
        "open",
        "Open in Color Tools".to_owned(),
        color.to_hex(),
        RowAction::Page {
            page: "main".to_owned(),
            params: json!({ "color": color.to_hex() }),
        },
    ));
    rows
}

/// A pleasant color: any hue, at a lightness and colorfulness sRGB has for all of them.
fn random() -> Rgb {
    use std::hash::{BuildHasher, RandomState};
    let hue = RandomState::new().hash_one(0) % 360;
    Rgb::from_oklch(deck_core::color::Oklch {
        l: 0.72,
        c: 0.15,
        h: (hue as f64).to_radians(),
    })
}

fn saved() -> Vec<Rgb> {
    Storage::get_item(SAVED)
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Puts the color first in the saved ones.
fn save(color: Rgb) {
    let mut colors = saved();
    colors.retain(|c| *c != color);
    colors.insert(0, color);
    colors.truncate(MAX_SAVED);
    store(&colors);
}

fn store(colors: &[Rgb]) {
    let Ok(text) = serde_json::to_string(colors) else {
        return;
    };
    if Storage::set_item(SAVED, text).is_err() {
        log::warn!("color-tools: the storage is full");
    }
}

fn page(text: Signal<SharedString>, uppercase: Signal<bool>) -> impl IntoElement {
    let color = computed(move || parse(&text.get()));
    // What is typed is no color most of the time: the last one stays.
    let shown = signal(color.get_untracked().unwrap_or_default());
    effect(move || {
        if let Some(color) = color.get() {
            shown.set(color);
        }
    });
    let saved_colors = signal(saved());
    // The background instance saves colors too.
    Storage::on_change(move |change| {
        if change.key().is_none_or(|key| key == SAVED) {
            saved_colors.set(saved());
        }
    });
    let save_shown = move || {
        if let Some(color) = color.get_untracked() {
            save(color);
            saved_colors.set(saved());
        }
    };
    scroll().app_class(class("flex-1")).child(
        view()
            .app_class(class("w-full max-w-[640px] self-center p-4 gap-4"))
            .child(
                view()
                    .app_class(class("flex-row gap-2"))
                    .child(view().app_class(class("flex-1")).child(color_field(text)))
                    .child(
                        deck_button()
                            .label("Save")
                            .variant(DeckButtonVariant::Primary)
                            .disabled(move || color.get().is_none())
                            .on_press(save_shown),
                    ),
            )
            .child(
                view()
                    .app_class(class("h-16 rounded-lg border border-border"))
                    .bg(move || paint(shown.get()))
                    .opacity(move || if color.get().is_some() { 1.0_f32 } else { 0.4 }),
            )
            .child(formats_section(text, uppercase))
            .child(
                deck_section()
                    .title("Steps")
                    .child(swatches(move || steps(shown.get()), text)),
            )
            .child(
                deck_section()
                    .title("Contrast")
                    .child(contrast_row("White text", shown, 0xff))
                    .child(contrast_row("Black text", shown, 0x00)),
            )
            .child(
                deck_section()
                    .title("Saved")
                    .child(swatches(move || saved_colors.get(), text))
                    .child(when(
                        move || saved_colors.get().is_empty(),
                        || text_line("Save a color to keep it here."),
                    )),
            )
            .child(
                deck_section().title("Settings").child(
                    deck_switch()
                        .label("Uppercase hex")
                        .checked(uppercase)
                        .on_change(move |on: &bool| {
                            let on = *on;
                            // The app answers with `deck.settings`, which moves the switch.
                            client::detach(async move {
                                client::set_setting("uppercase", on.into()).await?;
                                Ok(Value::Null)
                            });
                        }),
                ),
            ),
    )
}

fn text_line(line: &'static str) -> impl IntoElement {
    text(line).app_class(class("px-2 text-[13px] text-muted-foreground"))
}

fn color_field(value: Signal<SharedString>) -> impl IntoElement {
    deck_field()
        .value(value)
        .label("Color")
        .placeholder("#22c55e, rgb(34 197 94), hsl(142 71% 45%)")
        .mono(true)
        .auto_focus(true)
        .invalid(move || parse(&value.get()).is_none())
        .on_change(move |text: &SharedString| value.set(text.clone()))
}

fn formats_section(value: Signal<SharedString>, uppercase: Signal<bool>) -> impl IntoElement {
    // Which row was copied last, for a moment.
    let copied = signal(None::<usize>);
    let texts = computed(move || parse(&value.get()).map(|c| formats(c, uppercase.get())));
    deck_section()
        .title("Formats")
        .child(FORMATS.iter().enumerate().map(move |(i, name)| {
            deck_row()
                .title(*name)
                .value(move || {
                    texts
                        .get()
                        .map_or_else(|| "–".into(), |t| SharedString::from(t[i].clone()))
                })
                .action(move || {
                    if copied.get() == Some(i) {
                        "Copied"
                    } else {
                        "Copy"
                    }
                })
                .disabled(move || texts.get().is_none())
                .on_press(move || {
                    let Some(texts) = texts.get_untracked() else {
                        return;
                    };
                    let text = texts[i].clone();
                    spawn(async move {
                        if set_clipboard_text(text).await == ClipboardWrite::Failed {
                            log::warn!("color-tools: the clipboard took no text");
                            return;
                        }
                        copied.set(Some(i));
                        timer(Duration::from_millis(1500)).await;
                        if copied.get_untracked() == Some(i) {
                            copied.set(None);
                        }
                    });
                })
        }))
}

fn swatches(
    colors: impl Fn() -> Vec<Rgb> + 'static,
    value: Signal<SharedString>,
) -> impl IntoElement {
    view()
        .app_class(class("px-2 flex-row flex-wrap gap-2"))
        .child(each(
            colors,
            // Steps of a gray can be equal, and equal swatches are one.
            |color| *color,
            move |color, _| {
                deck_swatch()
                    .color(move || pigment(color.get()))
                    .label(move || color.get().to_hex())
                    .selected(move || parse(&value.get()) == Some(color.get()))
                    .on_press(move || value.set(color.get_untracked().to_hex().into()))
            },
        ))
}

fn contrast_row(title: &'static str, color: Signal<Rgb>, level: u8) -> impl IntoElement {
    let ink = Rgb {
        r: level,
        g: level,
        b: level,
    };
    view()
        .app_class(class("h-8 px-2 gap-3 flex-row items-center"))
        .child(text(title).app_class(class("w-20 text-[13px] text-muted-foreground")))
        .child(
            view()
                .app_class(class("h-6 px-2 rounded-md justify-center"))
                .bg(move || paint(color.get()))
                .child(
                    text("Aa")
                        .app_class(class("text-[13px] font-medium"))
                        .text_color(paint(ink)),
                ),
        )
        .child(
            text(move || contrast(color.get(), ink))
                .app_class(class("text-[13px] font-mono text-foreground")),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::Manifest;

    #[test]
    fn the_rows_do_only_what_the_manifest_declares() {
        let manifest = Manifest::parse(BUILT_IN.manifest).unwrap();
        let rows = palette_rows(parse("#22c55e").unwrap(), true);
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0].title, "#22C55E");
        for row in &rows {
            manifest.check_action(&row.action).unwrap();
        }
    }

    #[test]
    fn random_colors_differ_in_hue_only() {
        for _ in 0..20 {
            let color = random().to_oklch();
            assert!((color.l - 0.72).abs() < 0.02, "{color:?}");
        }
    }
}
