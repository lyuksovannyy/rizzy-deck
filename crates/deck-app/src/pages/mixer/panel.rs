//! The settings of one effect, made from what the effect says about its parameters.

use super::catalog::description;
use super::effects::{EDGE, EffectsView, Field, curves, initial_config, shapes};
use super::graph::has_gain;
use super::level::{Fader, Scale, decibels};
use super::reduction::{has_reading, legend};
use super::values;
use super::widgets::{IconToggle, note, picker, text_button, value_button};
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{EntryMenu as _, ROW_INSET, SectionHeader, Segmented, SteadyTooltip as _, does};
use deck_dsp::effects::convolver::MAX_IMPULSE_SECONDS;
use deck_dsp::{BandShape, EffectConfig, ImpulseResponse, MAX_BANDS, NodeId, ParamKind, ParamSpec};
use deck_soundboard::SoundReader;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem, ShowContextMenu};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::PathBuf;

/// The width of the labels in front of the controls, in design pixels.
const LABEL: f32 = 132.0;
/// The rate that impulse responses are read at. The convolver converts from any.
const IMPULSE_RATE: u32 = 48_000;

/// Reads the sound of a room from a file.
fn read_impulse(path: PathBuf) -> Result<ImpulseResponse, String> {
    let mut reader = SoundReader::open(&path, IMPULSE_RATE).map_err(|error| error.to_string())?;
    let most = u64::from(IMPULSE_RATE) * MAX_IMPULSE_SECONDS as u64;
    let samples = reader
        .read_to_end(most)
        .map_err(|error| error.to_string())?;
    let samples = samples.ok_or(format!(
        "The file is longer than {MAX_IMPULSE_SECONDS} seconds. Choose a recording of a room, not \
         of music."
    ))?;
    ImpulseResponse::new(IMPULSE_RATE, 2, &samples).map_err(|error| error.to_string())
}

/// A number in the panel.
struct Number {
    field: Field,
    /// What the row is called by the tests and in the tree of the interface.
    key: &'static str,
    label: SharedString,
    value: f32,
    unit: &'static str,
    scale: Scale,
}

/// A label with its controls.
#[derive(IntoElement)]
struct Labeled {
    label: SharedString,
    stacked: bool,
    color: Hsla,
    controls: Vec<AnyElement>,
}

impl ParentElement for Labeled {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.controls.extend(elements);
    }
}

impl RenderOnce for Labeled {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let tooltip = self.label.clone();
        let label = div()
            .id(SharedString::from(format!("label:{}", self.label)))
            .truncate()
            .text_color(self.color)
            // For a language or a text size that needs more room than there is.
            .steady_tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            .child(self.label);
        let controls = |this: Div| this.min_h(u(32.0)).flex().items_center().gap(u(12.0));
        match self.stacked {
            true => div()
                .pt(u(4.0))
                .child(label)
                .child(controls(div()).children(self.controls)),
            false => controls(div())
                .child(label.w(u(LABEL)).flex_none())
                .children(self.controls),
        }
    }
}

/// The shapes that the chosen band can have.
fn shape_items(this: &Entity<EffectsView>, menu: PopupMenu, current: BandShape) -> PopupMenu {
    shapes().fold(menu, |menu, (shape, name)| {
        let item = PopupMenuItem::new(name).checked(shape == current);
        menu.item(does(this, item, move |this, _, cx| {
            this.edit_band(cx, |band| band.shape = shape);
        }))
    })
}

impl EffectsView {
    /// A label in front of a control, or above it when there is little room.
    fn labeled(&self, label: impl Into<SharedString>, cx: &App) -> Labeled {
        Labeled {
            label: label.into(),
            stacked: self.is_narrow(),
            color: cx.tokens().text_secondary,
            controls: Vec::new(),
        }
    }

    fn render_number(&self, number: Number, cx: &Context<Self>) -> Labeled {
        let Number {
            field,
            key,
            label,
            value,
            unit,
            scale,
        } = number;
        let tokens = cx.tokens();
        let shown = match field {
            Field::Input => format!("{} dB", decibels(value)),
            _ => values::format(value, unit),
        };
        let this = cx.weak_entity();
        let fader = Fader::new(
            key,
            label.clone(),
            value,
            shown.clone(),
            scale,
            Axis::Horizontal,
        )
        .fill()
        .jumps()
        .on_change(move |value, _, cx| {
            // Fails only when the view was closed.
            let _ = this.update(cx, |this, cx| this.set(field, value, cx));
        });
        let typing = (self.typing.as_ref()).filter(|(typed, _)| *typed == field);
        let value = match typing {
            Some((_, typing)) => typing
                .field(SharedString::from(format!("{key}-input")), label.clone())
                .text_size(u(text::BODY))
                .into_any_element(),
            None => {
                let text = shown.clone();
                let id = SharedString::from(format!("{key}-value"));
                value_button(id, &label, shown, tokens.text, 0, cx)
                    .w_full()
                    .px(u(6.0))
                    .text_right()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.type_into(field, text.clone(), window, cx);
                    }))
                    .test_support()
                    .into_any_element()
            }
        };
        self.labeled(label.clone(), cx)
            .child(div().flex_1().min_w_0().child(fader))
            .child(div().w(u(80.0)).flex_none().child(value))
    }

    fn render_param(
        &self,
        label: &'static str,
        spec: &'static ParamSpec,
        config: &EffectConfig,
        cx: &Context<Self>,
    ) -> Labeled {
        let value = config
            .param(spec.key)
            .unwrap_or_else(|| values::default_of(spec));
        let field = Field::Param(spec.key);
        match spec.kind {
            ParamKind::Number {
                min,
                max,
                default,
                unit,
                scale,
            } => self.render_number(
                Number {
                    field,
                    key: spec.key,
                    label: label.into(),
                    value,
                    unit,
                    scale: values::scale_of(min, max, default, scale),
                },
                cx,
            ),
            ParamKind::Toggle { .. } => self.labeled(label, cx).child(
                Switch::new(spec.key)
                    .small()
                    .checked(value >= 0.5)
                    .accessibility_label(label)
                    .on_change(cx.listener(move |this, on: &bool, _, cx| {
                        this.set(field, f32::from(u8::from(*on)), cx);
                    })),
            ),
            ParamKind::Choice { options, .. } => {
                let chosen = (value.max(0.0) as usize).min(options.len() - 1);
                let letters: usize = options.iter().map(|option| option.len()).sum();
                let this = cx.weak_entity();
                let control = match options.len() <= 4 && letters <= 28 && !self.is_narrow() {
                    true => Segmented::new(
                        spec.key,
                        label,
                        options.iter().map(|option| (*option).into()).collect(),
                        Some(chosen),
                    )
                    .on_change(move |index, _, cx| {
                        // Fails only when the view was closed.
                        let _ = this.update(cx, |this, cx| this.set(field, index as f32, cx));
                    })
                    .into_any_element(),
                    false => picker(
                        spec.key,
                        label,
                        options[chosen],
                        Some(172.0),
                        cx.tokens().text,
                        1,
                        cx,
                    )
                    .dropdown_menu(move |menu, _, _| {
                        let menu = menu.max_h(px(360.0)).scrollable(true);
                        options
                            .iter()
                            .enumerate()
                            .fold(menu, |menu, (index, name)| {
                                let this = this.clone();
                                let item = PopupMenuItem::new(*name).checked(index == chosen);
                                menu.item(item.on_click(move |_, _, cx| {
                                    // Fails only when the view was closed.
                                    let _ = this
                                        .update(cx, |this, cx| this.set(field, index as f32, cx));
                                }))
                            })
                    })
                    .into_any_element(),
                };
                self.labeled(label, cx).child(control)
            }
        }
    }

    /// The numbers of the bands, to choose one.
    fn render_chips(&self, count: usize, cx: &Context<Self>) -> Div {
        let tokens = cx.tokens();
        let chips = (0..count).map(|index| {
            let chosen = index == self.band;
            let (rest, hovered) = match chosen {
                true => (tokens.selected, tokens.selected_hover),
                false => (tokens.raised, tokens.hovered),
            };
            div()
                .id(("chip", index))
                .role(Role::RadioButton)
                .aria_label(format!("Band {}", index + 1))
                .aria_selected(chosen)
                .test_support()
                .tab_index(0)
                .h(u(24.0))
                .min_w(u(28.0))
                .px(u(6.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(radius::SMALL))
                .border_1()
                .border_color(match chosen {
                    true => tokens.accent.opacity(0.4),
                    false => tokens.separator,
                })
                .bg(rest)
                .hover(move |style| style.bg(hovered))
                .active(|style| style.bg(tokens.pressed))
                .focus_visible(|style| style.border_color(tokens.accent))
                .text_color(match chosen {
                    true => tokens.text,
                    false => tokens.text_secondary,
                })
                .on_click(cx.listener(move |this, _, _, cx| this.select_band(index, cx)))
                .child((index + 1).to_string())
                // Its menu is about the band that is chosen, also with the keyboard.
                .capture_action(cx.listener(move |this, _: &ShowContextMenu, _, cx| {
                    this.select_band(index, cx);
                }))
                .entry_menu_of(
                    cx.weak_entity(),
                    None,
                    move |this, _, cx| this.select_band(index, cx),
                    |this, menu, _, cx| Self::band_menu(this, menu, cx),
                )
        });
        div()
            .flex()
            .flex_wrap()
            .gap(u(4.0))
            .py(u(4.0))
            .children(chips)
            .child(
                IconToggle::new("add-band", "plus", "Add band")
                    .disabled(count >= MAX_BANDS)
                    .on_click(cx.listener(|this, _, _, cx| this.add_band(1000.0, 0.0, cx))),
            )
    }

    fn render_equalizer(&self, cx: &Context<Self>) -> Option<Div> {
        let params = self.equalizer()?;
        let panel = div().child(self.render_chips(params.bands.len(), cx));
        let Some(band) = params.bands.get(self.band).copied() else {
            return Some(panel.child(note(
                "No bands. Add one here, or double-click in the curve.",
                cx,
            )));
        };
        let this = cx.weak_entity();
        let shape = picker(
            "shape",
            "Type",
            band.shape.label(),
            Some(132.0),
            cx.tokens().text,
            1,
            cx,
        )
        .dropdown_menu(move |menu, _, _| match this.upgrade() {
            Some(this) => shape_items(&this, menu, band.shape),
            None => menu,
        });
        let number = |field, key, label: &'static str, value, unit, scale| Number {
            field,
            key,
            label: label.into(),
            value,
            unit,
            scale,
        };
        let index = self.band;
        let frequency = number(
            Field::Frequency,
            "frequency",
            "Frequency",
            band.freq_hz,
            "Hz",
            Scale::log(20.0, 20_000.0, 1000.0),
        );
        let gain = number(
            Field::Gain,
            "gain",
            "Gain",
            band.gain_db,
            "dB",
            Scale::linear(-24.0, 24.0, 0.0),
        );
        let width = number(
            Field::Width,
            "width",
            "Sharpness (Q)",
            band.q,
            "",
            Scale::log(0.1, 30.0, 1.0),
        );
        Some(
            panel
                .child(
                    self.labeled(format!("Band {}", index + 1), cx)
                        .child(shape)
                        .child(
                            Switch::new("band-on")
                                .small()
                                .checked(band.enabled)
                                .accessibility_label(format!("Band {}", index + 1))
                                .on_change(cx.listener(|this, on: &bool, _, cx| {
                                    let on = *on;
                                    this.edit_band(cx, |band| band.enabled = on);
                                })),
                        )
                        .child(div().flex_1())
                        .child(
                            IconToggle::new("remove-band", "trash", "Remove band").on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.remove_band(index, cx);
                                }),
                            ),
                        ),
                )
                .child(self.render_number(frequency, cx))
                .when(has_gain(band.shape), |this| {
                    this.child(self.render_number(gain, cx))
                })
                .child(self.render_number(width, cx)),
        )
    }

    /// What can be done with the band that is chosen, as beside its number.
    pub(super) fn band_menu(this: &Entity<Self>, menu: PopupMenu, cx: &App) -> PopupMenu {
        let view = this.read(cx);
        let index = view.band;
        let band = view.equalizer().and_then(|params| params.bands.get(index));
        let Some(band) = band.copied() else {
            return menu;
        };
        let label = match band.enabled {
            true => "Switch off",
            false => "Switch on",
        };
        let menu = menu
            .item(does(this, PopupMenuItem::new(label), move |this, _, cx| {
                this.edit_band(cx, |of| of.enabled = !band.enabled);
            }))
            .separator();
        shape_items(this, menu, band.shape).separator().item(does(
            this,
            PopupMenuItem::new("Remove band").danger(),
            move |this, _, cx| this.remove_band(index, cx),
        ))
    }

    /// Lets the user choose a recording of a room or a speaker.
    fn choose_impulse(&mut self, cx: &mut Context<Self>) {
        // Another effect may be chosen by the time the file is read.
        let Some(node) = self.selected() else { return };
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn(async move |this, cx| {
            let path = match answer.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                Ok(Err(error)) => {
                    // Fails only when the view was closed.
                    let _ = this.update(cx, |this, _| {
                        let what = "The file dialog could not be opened";
                        this.services.notify.error(what, error);
                    });
                    None
                }
                // Cancelled.
                Ok(Ok(None)) | Err(_) => None,
            };
            let Some(path) = path else { return };
            let read = cx.background_executor().spawn(async { read_impulse(path) });
            let read = read.await;
            // Fails only when the view was closed.
            let _ = this.update(cx, |this, cx| match read {
                Ok(impulse) => this.set_impulse(node, Some(impulse), cx),
                Err(error) => (this.services.notify).error("The file was not loaded", error),
            });
        })
        .detach();
    }

    /// Gives this convolver another sound, whatever is shown.
    pub fn set_impulse(
        &mut self,
        node: NodeId,
        impulse: Option<ImpulseResponse>,
        cx: &mut Context<Self>,
    ) {
        let Some(EffectConfig::Convolver(mut params)) = self.config_of(node) else {
            let why = "The effect it was for was removed.";
            (self.services.notify).error("The recording was not used", why);
            return;
        };
        params.impulse = impulse;
        self.set_config_of(node, EffectConfig::Convolver(params), cx);
    }

    fn render_impulse(&self, config: &EffectConfig, cx: &Context<Self>) -> Option<Labeled> {
        let EffectConfig::Convolver(params) = config else {
            return None;
        };
        let text = match &params.impulse {
            Some(impulse) => {
                let seconds = impulse.frames() as f32 / impulse.sample_rate() as f32;
                format!("{seconds:.1} s")
            }
            None => "None. The sound passes as it is.".into(),
        };
        Some(
            self.labeled("Recording", cx)
                .child(
                    text_button("choose-impulse", None, "Choose file\u{2026}", cx)
                        .on_click(cx.listener(|this, _, _, cx| this.choose_impulse(cx))),
                )
                .child(note(text, cx).flex_1().min_w_0()),
        )
    }

    fn render_input(&self, db: f32, cx: &Context<Self>) -> Div {
        div()
            .child(self.panel_title("Input", "The level before the effects", None, cx))
            .child(self.render_number(
                Number {
                    field: Field::Input,
                    key: "input-gain",
                    label: "Level".into(),
                    value: db,
                    unit: "dB",
                    scale: Scale::LEVEL,
                },
                cx,
            ))
    }

    fn panel_title(
        &self,
        name: &'static str,
        text: impl Into<SharedString>,
        action: Option<AnyElement>,
        cx: &App,
    ) -> Div {
        let tokens = cx.tokens();
        div()
            .flex()
            .items_start()
            .gap(u(8.0))
            .pb(u(8.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_color(tokens.text).child(name))
                    .child(div().text_color(tokens.text_secondary).child(text.into())),
            )
            .children(action)
    }

    /// The menu with curves of an equalizer, and the button that undoes all changes.
    fn render_actions(&self, config: &EffectConfig, cx: &Context<Self>) -> AnyElement {
        let kind = config.kind();
        let is_eq = matches!(config, EffectConfig::ParametricEq(_));
        let this = cx.weak_entity();
        div()
            .flex_none()
            .flex()
            .gap(u(8.0))
            .when(is_eq, |row| {
                row.child(text_button("curves", None, "Curves", cx).dropdown_menu(
                    move |menu, _, _| {
                        let menu = menu.max_h(px(400.0)).scrollable(true);
                        curves().fold(menu, |menu, (name, params)| {
                            let this = this.clone();
                            menu.item(PopupMenuItem::new(name).on_click(move |_, _, cx| {
                                let config = EffectConfig::ParametricEq(params.clone());
                                // Fails only when the view was closed.
                                let _ = this.update(cx, |this, cx| this.set_config(config, cx));
                            }))
                        })
                    },
                ))
            })
            .child(
                IconToggle::new("reset", "rotate-ccw", "Reset all settings")
                    .disabled(*config == initial_config(kind))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.typing = None;
                        this.set_config(initial_config(kind), cx);
                    })),
            )
            .into_any_element()
    }

    /// Everything about the effect that is chosen.
    pub(super) fn render_panel(&mut self, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let content = match self.current().cloned() {
            None => self.render_input(self.input_db().unwrap_or_default(), cx),
            Some(node) => {
                let kind = node.config.kind();
                let text = match node.is_voice {
                    true => format!("{}. Part of the voice changer.", description(kind)),
                    false => description(kind).into(),
                };
                let actions = self.render_actions(&node.config, cx);
                let groups = values::groups(kind.specs())
                    .into_iter()
                    .map(|(title, list)| {
                        let rows = list
                            .into_iter()
                            .map(|(label, spec)| self.render_param(label, spec, &node.config, cx));
                        div()
                            .when(!title.is_empty(), |this| {
                                // Its text is on the line of the labels.
                                this.child(div().mx(u(-ROW_INSET)).child(SectionHeader::new(title)))
                            })
                            .children(rows)
                    });
                let groups: Vec<_> = groups.collect();
                div()
                    .child(self.panel_title(kind.name(), text, Some(actions), cx))
                    .when(has_reading(kind) && !node.bypassed, |this| {
                        this.child(
                            self.labeled(legend(kind), cx).child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .mx(u(7.0))
                                    .child(self.reading.clone()),
                            ),
                        )
                    })
                    .children(self.render_equalizer(cx))
                    .children(self.render_impulse(&node.config, cx))
                    .children(groups)
            }
        };
        let content = content.px(u(EDGE)).py(u(12.0));
        if self.is_narrow() {
            // Scrolls with the list above it.
            return content.into_any_element();
        }
        div()
            .relative()
            .size_full()
            .child(
                div()
                    .id("panel")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.panel_scroll)
                    .child(content),
            )
            .vertical_scrollbar(&self.panel_scroll)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    /// A short recording: a click that fades away.
    fn write_wav(path: &std::path::Path, seconds: u32) {
        let rate = 8000u32;
        let data: Vec<u8> = (0..rate * seconds)
            .flat_map(|frame| (((-(frame as f32) / 400.0).exp() * 20_000.0) as i16).to_le_bytes())
            .collect();
        let mut file = Vec::new();
        file.extend(b"RIFF");
        file.extend((36 + data.len() as u32).to_le_bytes());
        file.extend(b"WAVEfmt ");
        file.extend(16u32.to_le_bytes());
        file.extend(1u16.to_le_bytes());
        file.extend(1u16.to_le_bytes());
        file.extend(rate.to_le_bytes());
        file.extend((rate * 2).to_le_bytes());
        file.extend(2u16.to_le_bytes());
        file.extend(16u16.to_le_bytes());
        file.extend(b"data");
        file.extend((data.len() as u32).to_le_bytes());
        file.extend(data);
        std::fs::write(path, file).unwrap();
    }

    #[test]
    fn rooms_are_read_from_files() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("room.wav");
        write_wav(&path, 1);
        let impulse = read_impulse(path.clone()).unwrap();
        assert_eq!(impulse.sample_rate(), IMPULSE_RATE);
        assert_eq!(impulse.channels(), 2);
        let seconds = impulse.frames() as f32 / IMPULSE_RATE as f32;
        assert!((seconds - 1.0).abs() < 0.05, "{seconds}");
        write_wav(&path, 13);
        assert!(read_impulse(path).unwrap_err().contains("12 seconds"));
        assert!(read_impulse(folder.path().join("nothing.wav")).is_err());
    }
}
