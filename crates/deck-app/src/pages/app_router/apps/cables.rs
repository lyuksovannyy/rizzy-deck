//! The virtual cables, where the system cannot create devices for others: which there are and what uses them,
//! how many are missing, and the pairs that the user marks.

use super::*;
use crate::pages::mixer::widgets::{note, text_button};
use crate::ui::{ICON_GAP, ROW_INSET, icon};
use deck_core::media::AudioFormat;
use deck_routing::{CablePair, MissingCables, VirtualCable, VirtualProduct};
use gpui_kit::prelude::FluentBuilder as _;

/// Where VB-CABLE and its packs are.
const VB_CABLE_PAGE: &str = "https://vb-audio.com/Cable/";

/// The pair that is being put together: the output and the input.
#[derive(Default)]
pub(super) struct Draft {
    output: Option<String>,
    input: Option<String>,
}

impl Draft {
    fn end(&mut self, direction: Direction) -> &mut Option<String> {
        match direction {
            Direction::Playback => &mut self.output,
            Direction::Recording => &mut self.input,
        }
    }

    fn pair(&self) -> Option<CablePair> {
        let (output, input) = self.output.clone().zip(self.input.clone())?;
        Some(CablePair { output, input })
    }
}

/// How the settings name a device: as people see it, or by its internal name if another one looks the same.
fn setting_of(graph: &Graph, node: &Node, direction: Direction) -> String {
    let same = |other: &&Node| other.label() == node.label();
    match graph.devices(direction).filter(same).count() {
        0 | 1 => node.label().to_owned(),
        _ => node.name.clone(),
    }
}

/// The devices that can be an end of a cable that the user marks: neither the deck's own nor an end of one
/// that is used already.
fn candidates<'a>(
    graph: &'a Graph,
    cables: &'a [VirtualCable],
    direction: Direction,
) -> impl Iterator<Item = &'a Node> {
    graph.devices(direction).filter(move |node| {
        let mut usable = cables.iter().filter(|cable| cable.is_usable());
        node.owner.is_none() && !usable.any(|cable| cable.has_end(node.id))
    })
}

/// The pairs that VoiceMeeter offers and nobody has marked.
fn offered(cables: &[VirtualCable]) -> impl Iterator<Item = &VirtualCable> {
    cables.iter().filter(|cable| {
        let is_voicemeeter = cable.product == Some(VirtualProduct::VoiceMeeter);
        is_voicemeeter && !cable.is_usable() && cable.sink.is_some() && cable.source.is_some()
    })
}

fn ends_text(output: &str, input: &str) -> String {
    format!("{output} \u{2192} {input}")
}

impl Apps {
    /// Whether the sound of the device that stands for one of the deck's is converted on its way.
    pub(super) fn is_converted(&self, node: &Node) -> bool {
        let graph = &self.known.graph;
        let cables = self.config.cables(graph).into_iter();
        let mut cables = cables.filter(|cable| cable.has_end(node.id));
        cables.any(|cable| {
            cable
                .format_advice(graph, AudioFormat::STEREO_48K)
                .is_some()
        })
    }

    fn mark(&mut self, pair: CablePair, cx: &mut Context<Self>) {
        self.configure("The cable was not marked", cx, |config| {
            if !config.marked_cables.contains(&pair) {
                config.marked_cables.push(pair);
            }
        });
    }

    fn unmark(&mut self, pair: &CablePair, cx: &mut Context<Self>) {
        self.configure("The cable is still marked", cx, |config| {
            config.marked_cables.retain(|known| known != pair);
        });
    }

    /// The deck's devices that a cable stands in for.
    fn users_of(&self, cable: &VirtualCable) -> Vec<String> {
        let nodes = self.known.nodes.iter();
        // The microphone is there twice, once for each side.
        let nodes = nodes.filter(|(device, _)| **device != DeckDevice::Microphone);
        let of_cable = nodes.filter(|(_, node)| cable.sink == Some(node.id));
        of_cable
            .filter_map(|(device, _)| {
                let name = name_in(&self.config, &self.known.graph, &device.reference()?);
                Some(name.to_string())
            })
            .collect()
    }

    /// The pair in the settings that a cable comes from.
    fn pair_of(&self, cable: &VirtualCable) -> Option<&CablePair> {
        let id = |direction, name: &str| Some(self.known.graph.device(direction, name)?.id);
        self.config.marked_cables.iter().find(|pair| {
            cable.is_marked
                && id(Direction::Playback, &pair.output) == cable.sink
                && id(Direction::Recording, &pair.input) == cable.source
        })
    }

    /// The section, where cables are needed or were marked.
    pub(super) fn render_cables(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let Some(capabilities) = &self.known.capabilities else {
            return Vec::new();
        };
        let needs_cables = !capabilities.virtual_sinks || capabilities.private_sinks;
        if !needs_cables && self.config.marked_cables.is_empty() {
            return Vec::new();
        }
        let graph = &self.known.graph;
        let cables = self.config.cables(graph);
        let mut rows = vec![SectionHeader::new("Virtual cables").into_any_element()];
        if let Some(missing) = self.config.missing_cables(graph, capabilities) {
            rows.push(self.render_missing(&missing, cx));
        }
        let mut shown: Vec<&CablePair> = Vec::new();
        for (at, cable) in cables.iter().filter(|cable| cable.is_usable()).enumerate() {
            let pair = self.pair_of(cable);
            shown.extend(pair);
            rows.push(self.render_cable(at, cable, pair, cx));
        }
        for (at, cable) in offered(&cables).enumerate() {
            rows.extend(self.render_voicemeeter(at, cable, cx));
        }
        // Those that are gone, or have an end that another one has already.
        let rest = self.config.marked_cables.iter().enumerate();
        for (at, pair) in rest.filter(|(_, pair)| !shown.contains(pair)) {
            let row = ListRow::new(("marked-cable", at), ends_text(&pair.output, &pair.input));
            let is_there = graph.device(Direction::Playback, &pair.output).is_some()
                && graph.device(Direction::Recording, &pair.input).is_some();
            let text = match is_there {
                true => "Marked by you, and not needed: a cable above has these ends",
                false => "Marked by you, not connected",
            };
            rows.push(self.with_removal(at, row, text.into(), pair, cx));
        }
        rows.push(self.render_draft(&cables, cx));
        rows
    }

    fn render_missing(&self, missing: &MissingCables, cx: &Context<Self>) -> AnyElement {
        let tokens = cx.tokens();
        div()
            .id("missing-cables")
            .test_support()
            .px(u(ROW_INSET))
            .py(u(8.0))
            .flex()
            .gap(u(ICON_GAP))
            .child(
                div()
                    .flex_none()
                    .pt(u(1.0))
                    .child(icon("triangle-alert", 14.0, tokens.warning)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(u(8.0))
                    .child(
                        div()
                            .text_size(u(text::BODY))
                            .line_height(u(20.0))
                            .text_color(tokens.text)
                            .child(missing.to_string()),
                    )
                    .child(note(format!("{}.", MissingCables::CHOICES), cx))
                    .child(
                        text_button("get-cables", Some("external-link"), "VB-CABLE page", cx)
                            .on_click(cx.listener(|this, _, _, cx| {
                                let services = this.services.clone();
                                // It starts another program.
                                let open = cx.background_spawn(async move {
                                    let opened = services.finder.opener().open_url(VB_CABLE_PAGE);
                                    report("The page was not opened", opened, &services);
                                });
                                open.detach();
                            })),
                    ),
            )
            .into_any_element()
    }

    /// A cable that can be used, with what makes it sound worse than it could.
    fn render_cable(
        &self,
        at: usize,
        cable: &VirtualCable,
        pair: Option<&CablePair>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let graph = &self.known.graph;
        let label = |end: Option<NodeId>| {
            let node = end.and_then(|end| graph.node(end));
            node.map(Node::label).unwrap_or_default()
        };
        let users = self.users_of(cable);
        let mut words = vec![match users.is_empty() {
            true => "Free".to_owned(),
            false => format!("Used by {}", users.join(", ")),
        }];
        words.push(match (pair, cable.product) {
            (Some(_), _) => "marked by you".to_owned(),
            (None, Some(product)) => format!("{}, found by itself", product.title()),
            (None, None) => "found by itself".to_owned(),
        });
        let text = words.join(" \u{b7} ");
        let title = ends_text(label(cable.sink), label(cable.source));
        let row = ListRow::new(("cable", at), title);
        let row = match pair {
            Some(pair) => self.with_removal(at, row, text, pair, cx),
            None => {
                (self.with_note(row.icon("cable").role(Role::ListItem), text)).into_any_element()
            }
        };
        let format = cable.format_advice(graph, AudioFormat::STEREO_48K);
        let driver = cable.driver_advice(graph);
        let advice = |text: String| {
            div()
                .pl(u(ROW_INSET))
                .pr(u(ROW_INSET))
                .pb(u(8.0))
                .flex()
                .gap(u(ICON_GAP))
                .child(icon("triangle-alert", 14.0, cx.tokens().warning))
                .child(
                    note(text, cx)
                        .flex_1()
                        .min_w_0()
                        .text_color(cx.tokens().text_secondary),
                )
        };
        div()
            .child(row)
            .children(format.into_iter().chain(driver).map(advice))
            .into_any_element()
    }

    /// A pair of the user's, which the button at its end and its menu take away.
    fn with_removal(
        &self,
        at: usize,
        row: ListRow,
        text: String,
        pair: &CablePair,
        cx: &Context<Self>,
    ) -> AnyElement {
        const REMOVE: &str = "Remove mark";
        let (clicked, chosen) = (pair.clone(), pair.clone());
        let row = row.icon("cable").role(Role::ListItem).trailing(
            IconToggle::new("unmark", "x", REMOVE)
                .on_click(cx.listener(move |this, _, _, cx| this.unmark(&clicked, cx))),
        );
        div()
            .id(("marked-cable-entry", at))
            .test_support()
            .child(self.with_note(row, text))
            .entry_menu_of(
                cx.weak_entity(),
                None,
                |_, _, _| {},
                move |this, menu, _, _| {
                    let pair = chosen.clone();
                    let item = PopupMenuItem::new(REMOVE);
                    menu.item(does(this, item, move |this, _, cx| this.unmark(&pair, cx)))
                },
            )
            .into_any_element()
    }

    /// VoiceMeeter, which is not used before the user says so.
    fn render_voicemeeter(
        &self,
        at: usize,
        cable: &VirtualCable,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        const USE: &str = "Use as a cable";
        let graph = &self.known.graph;
        let (output, input) = (graph.node(cable.sink?)?, graph.node(cable.source?)?);
        let pair = CablePair {
            output: setting_of(graph, output, Direction::Playback),
            input: setting_of(graph, input, Direction::Recording),
        };
        let (clicked, chosen) = (pair.clone(), pair);
        let row = ListRow::new(
            ("offered-cable", at),
            ends_text(output.label(), input.label()),
        )
        .icon("cable")
        .role(Role::ListItem)
        .trailing(
            text_button("use-cable", None, USE, cx)
                .on_click(cx.listener(move |this, _, _, cx| this.mark(clicked.clone(), cx))),
        );
        let text = "Not used: it carries sound only while VoiceMeeter runs, as set up there";
        let row = div()
            .id(("offered-cable-entry", at))
            .child(self.with_note(row, text.into()))
            .entry_menu_of(
                cx.weak_entity(),
                None,
                |_, _, _| {},
                move |this, menu, _, _| {
                    let pair = chosen.clone();
                    let item = PopupMenuItem::new(USE);
                    menu.item(does(this, item, move |this, _, cx| {
                        this.mark(pair.clone(), cx)
                    }))
                },
            );
        Some(row.into_any_element())
    }

    /// Two devices to choose, and the button that makes them a cable.
    fn render_draft(&self, cables: &[VirtualCable], cx: &Context<Self>) -> AnyElement {
        let end = |id: &'static str, label: &'static str, direction, chosen: &Option<String>| {
            let shown = chosen.clone().unwrap_or_else(|| label.to_owned());
            let color = match chosen {
                Some(_) => cx.tokens().text,
                None => cx.tokens().text_tertiary,
            };
            let (this, cables) = (cx.weak_entity(), cables.to_vec());
            picker(id, label, shown, Some(self.picker_width()), color, 1, cx).dropdown_menu(
                move |menu, _, cx| match this.upgrade() {
                    Some(this) => Self::end_menu(&this, menu, &cables, direction, cx),
                    None => menu,
                },
            )
        };
        let pair = self.draft.pair();
        div()
            .px(u(ROW_INSET))
            .py(u(8.0))
            .flex()
            .flex_col()
            .gap(u(8.0))
            .child(note(
                "Another product? Choose its two ends. What is played to the output has to come out of the \
                 input by itself.",
                cx,
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(u(8.0))
                    .child(end(
                        "cable-output",
                        "Output",
                        Direction::Playback,
                        &self.draft.output,
                    ))
                    .child(icon("arrow-right", 14.0, cx.tokens().text_tertiary))
                    .child(end(
                        "cable-input",
                        "Input",
                        Direction::Recording,
                        &self.draft.input,
                    ))
                    .child(
                        text_button("mark-cable", None, "Mark as a cable", cx)
                            .disabled(pair.is_none())
                            .tooltip("This output and this input are two ends of one cable")
                            .when_some(pair, |button, pair| {
                                button.on_click(cx.listener(move |this, _, _, cx| {
                                    this.draft = Draft::default();
                                    this.mark(pair.clone(), cx);
                                    cx.notify();
                                }))
                            }),
                    ),
            )
            .into_any_element()
    }

    fn end_menu(
        this: &Entity<Self>,
        menu: PopupMenu,
        cables: &[VirtualCable],
        direction: Direction,
        cx: &App,
    ) -> PopupMenu {
        let view = this.read(cx);
        let graph = &view.known.graph;
        let chosen = match direction {
            Direction::Playback => &view.draft.output,
            Direction::Recording => &view.draft.input,
        };
        let menu = menu.max_h(px(400.0)).scrollable(true);
        let mut nodes = candidates(graph, cables, direction).peekable();
        if nodes.peek().is_none() {
            return menu.label("There is no other device");
        }
        nodes.fold(menu, |menu, node| {
            let value = setting_of(graph, node, direction);
            let item = PopupMenuItem::new(node.label().to_owned())
                .checked(chosen.as_ref() == Some(&value));
            menu.item(does(this, item, move |this, _, cx| {
                *this.draft.end(direction) = Some(value.clone());
                cx.notify();
            }))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::app_router::apps::tests::node;
    use core::prelude::v1::test;
    use deck_routing::NodeClass;

    #[test]
    fn a_device_is_named_as_people_see_it_unless_two_look_the_same() {
        let mut graph = Graph::default();
        for (id, name, label) in [(1, "a", "Line"), (2, "b", "Line"), (3, "c", "Other")] {
            graph
                .nodes
                .insert(NodeId(id), node(id, name, label, NodeClass::Sink));
        }
        let name = |id| setting_of(&graph, &graph.nodes[&NodeId(id)], Direction::Playback);
        assert_eq!([1, 2, 3].map(name), ["a", "b", "Other"]);
    }

    #[test]
    fn only_voicemeeter_is_offered_and_ends_in_use_are_not() {
        let mut graph = Graph::default();
        for (id, label, class) in [
            (1, "CABLE Input (VB-Audio Virtual Cable)", NodeClass::Sink),
            (
                2,
                "CABLE Output (VB-Audio Virtual Cable)",
                NodeClass::Source,
            ),
            (
                3,
                "Voicemeeter Input (VB-Audio Voicemeeter VAIO)",
                NodeClass::Sink,
            ),
            (
                4,
                "Voicemeeter Output (VB-Audio Voicemeeter VAIO)",
                NodeClass::Source,
            ),
            (5, "Speakers (NVIDIA Broadcast)", NodeClass::Sink),
            (6, "Microphone (NVIDIA Broadcast)", NodeClass::Source),
        ] {
            graph
                .nodes
                .insert(NodeId(id), node(id, label, label, class));
        }
        let cables = RoutingConfig::default().cables(&graph);
        let sinks: Vec<_> = offered(&cables).map(|cable| cable.sink).collect();
        assert_eq!(sinks, [Some(NodeId(3))]);
        let ends: Vec<_> = candidates(&graph, &cables, Direction::Playback).collect();
        let ends: Vec<u64> = ends.into_iter().map(|node| node.id.0).collect();
        assert_eq!(ends, [3, 5]);
    }
}
