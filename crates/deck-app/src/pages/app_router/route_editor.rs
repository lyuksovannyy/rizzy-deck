//! Making a route, or giving one other ends: where the sound comes from, who hears it, and what
//! happens to what is heard there now.

use super::route_choices::{
    Draft, Offer, Offers, destination_icon, explain, image_of, is_voice, look, microphone,
    source_icon,
};
use crate::pages::macros::picker::{
    Choice, LeftOut, Picker, PickerEvent, Typed, is_wider, picker_button,
};
use crate::pages::mixer::widgets::note;
use crate::services::{RouteError, Services, sentence};
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{Named as _, SteadyTooltip as _, Switch, icon};
use deck_routing::{AppRef, AudioRoute, RouteDestination, RouteSource, RouteState, RoutingConfig};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::Path;
use std::sync::Arc;

/// One of the two ends of a route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// Where the sound comes from.
    Source,
    /// Who hears it.
    Destination,
}

/// The editor is done, with the id of the route that it made or changed.
pub struct Done(pub Option<String>);

/// How many entries of a kind are listed before something is typed, so that the other kinds are
/// seen.
const LIMIT: usize = 5;
/// In front of what was typed, for the two things that a destination can be.
const APP: &str = "app:";
const NEW_MICROPHONE: &str = "microphone:";

/// Something to know about a route that can be made.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Remark {
    text: SharedString,
    /// It is something that the user may not want.
    warns: bool,
}

/// What is known about the draft as it is.
#[derive(Debug, Clone, PartialEq, Default)]
enum Verdict {
    /// An end is missing, or the router has not answered yet.
    #[default]
    Open,
    /// It can be made; with what is good to know.
    Good(Vec<Remark>),
    /// It cannot, and why.
    Bad(SharedString),
}

/// The view.
pub struct RouteEditor {
    services: Services,
    draft: Draft,
    offers: Offers,
    images: [Option<Arc<Path>>; 2],
    picker: Option<(End, Entity<Picker>)>,
    /// How wide the buttons of the ends are.
    widths: [Pixels; 2],
    verdict: Verdict,
    /// Counts the questions to the router; an answer to an older one is not wanted.
    turn: usize,
    /// It is being saved.
    saving: bool,
    narrow: bool,
    focus: FocusHandle,
}

impl EventEmitter<Done> for RouteEditor {}

/// The entries that can be chosen, the others with the reason, and a line about how many these are.
/// `is_itself` says which of them nobody would miss.
fn sorted<T>(
    offers: &[Offer<T>],
    is_itself: impl Fn(&T) -> bool,
) -> (Vec<Choice>, Vec<LeftOut>, Option<SharedString>) {
    let (good, bad): (Vec<_>, Vec<_>) = offers.iter().partition(|offer| offer.problem.is_none());
    let missed: Vec<_> = bad.iter().filter(|offer| !is_itself(&offer.end)).collect();
    let howls = |offer: &&&Offer<T>| (offer.problem.as_ref()).is_some_and(|p| p.contains("howl"));
    let line = match (missed.len(), missed.iter().all(howls)) {
        (0, _) => None,
        (1, true) => Some("1 more would howl and is not listed.".to_owned()),
        (count, true) => Some(format!("{count} more would howl and are not listed.")),
        (1, false) => Some("1 more cannot be used. Type its name to see why.".to_owned()),
        (count, false) => Some(format!(
            "{count} more cannot be used. Type a name to see why."
        )),
    };
    let left_out = bad.iter().filter_map(|offer| {
        Some(LeftOut {
            title: offer.choice.title.clone(),
            reason: offer.problem.clone()?,
        })
    });
    let good = good.into_iter().map(|offer| offer.choice.clone());
    (good.collect(), left_out.collect(), line.map(Into::into))
}

/// The end with the id that a list gave.
fn find<'a, T>(offers: &'a [Offer<T>], id: &str) -> Option<&'a T> {
    let mut offers = offers.iter();
    offers
        .find(|offer| offer.choice.id == id)
        .map(|offer| &offer.end)
}

impl RouteEditor {
    /// Makes a new route, or changes this one.
    pub fn new(of: Option<AudioRoute>, narrow: bool, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            services: Services::global(cx).clone(),
            draft: Draft::new(of),
            offers: Offers::default(),
            images: [None, None],
            picker: None,
            widths: [px(0.0); 2],
            verdict: Verdict::Open,
            turn: 0,
            saving: false,
            narrow,
            focus: cx.focus_handle(),
        };
        this.look(cx);
        this
    }

    /// What was chosen so far.
    pub fn draft(&self) -> &Draft {
        &self.draft
    }

    /// Everything there is to choose from, and why some of it cannot be.
    pub fn offers(&self) -> &Offers {
        &self.offers
    }

    /// The list that is open.
    pub fn picker(&self) -> Option<&Entity<Picker>> {
        self.picker.as_ref().map(|(_, picker)| picker)
    }

    /// Whether the route can be made as it is.
    pub fn is_ready(&self) -> bool {
        matches!(self.verdict, Verdict::Good(_)) && !self.saving
    }

    /// The keyboard is here while it is on none of the controls.
    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    /// Gives it the keyboard after the user was somewhere else, and closes a list that was left open.
    pub fn come_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.picker = None;
        cx.defer_in(window, |this, window, cx| this.focus.focus(window, cx));
        cx.notify();
    }

    /// What is good to know about it.
    pub fn remarks(&self) -> Vec<SharedString> {
        match &self.verdict {
            Verdict::Good(remarks) => remarks.iter().map(|remark| remark.text.clone()).collect(),
            _ => Vec::new(),
        }
    }

    /// Why it cannot, if that is known.
    pub fn problem(&self) -> Option<&SharedString> {
        match &self.verdict {
            Verdict::Bad(problem) => Some(problem),
            _ => None,
        }
    }

    /// Lays it out for the width there is.
    pub fn set_narrow(&mut self, narrow: bool, cx: &mut Context<Self>) {
        if self.narrow != narrow {
            self.narrow = narrow;
            cx.notify();
        }
    }

    /// Asks again what there is and whether the route can be, because one of them has changed.
    pub fn look(&mut self, cx: &mut Context<Self>) {
        self.turn += 1;
        let turn = self.turn;
        let (services, draft) = (self.services.clone(), self.draft.clone());
        let job = cx.background_executor().spawn(async move {
            let offers = look(&services, &draft);
            let image = |app: Option<&AppRef>| image_of(&services, app?);
            let images = [image(draft.source_app()), image(draft.destination_app())];
            (offers, images, judge(&services, &draft))
        });
        cx.spawn(async move |this, cx| {
            let (offers, images, verdict) = job.await;
            // Fails when the editor was closed meanwhile.
            let _ = this.update(cx, |this, cx| {
                if this.turn != turn {
                    return;
                }
                this.images = images;
                this.verdict = verdict;
                if this.offers != offers {
                    this.offers = offers;
                    this.fill_picker(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn choices(&self, end: End) -> (Vec<Choice>, Vec<LeftOut>, Option<SharedString>) {
        // That an application is not offered to itself is no news.
        let (source, destination) = (self.draft.source_app(), self.draft.destination_app());
        match end {
            End::Source => sorted(&self.offers.sources, |source| match source {
                RouteSource::App { app, title: None } => {
                    destination.is_some_and(|known| known.is_same(app))
                }
                _ => false,
            }),
            End::Destination => {
                let is_itself = |destination: &RouteDestination| match destination {
                    RouteDestination::App { app, .. } => {
                        source.is_some_and(|known| known.is_same(app))
                    }
                    _ => false,
                };
                sorted(&self.offers.destinations, is_itself)
            }
        }
    }

    fn fill_picker(&mut self, cx: &mut Context<Self>) {
        let Some((end, picker)) = &self.picker else {
            return;
        };
        let (choices, left_out, note) = self.choices(*end);
        picker.update(cx, |picker, cx| {
            picker.set_choices(choices, cx);
            picker.set_left_out(left_out, note, cx);
        });
    }

    /// Opens the list for one end, or closes it.
    pub fn open_picker(
        &mut self,
        end: End,
        open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !open {
            // Not the other one, if a click went from one button to the next.
            self.picker = self.picker.take().filter(|(known, _)| *known != end);
            cx.notify();
            return;
        }
        let (choices, left_out, note) = self.choices(end);
        let app = |detail: &'static str| Typed {
            prefix: APP.into(),
            verb: "Application called".into(),
            detail: detail.into(),
            icon: "app-window".into(),
            always: false,
        };
        let (label, typed) = match end {
            End::Source => (
                "Search applications and devices",
                vec![app("As soon as it plays")],
            ),
            End::Destination => {
                let microphone = Typed {
                    prefix: NEW_MICROPHONE.into(),
                    verb: "New microphone called".into(),
                    detail: SharedString::default(),
                    icon: "mic".into(),
                    always: true,
                };
                let typed = vec![app("As soon as it records"), microphone];
                ("Search, or name a new microphone", typed)
            }
        };
        let width = self.widths[end as usize];
        let picker = cx.new(|cx| {
            let picker = Picker::new(label, choices, window, cx);
            let mut picker = picker.with_typed(typed).with_limit(LIMIT, cx);
            picker.set_left_out(left_out, note, cx);
            picker.set_min_width(width, cx);
            picker
        });
        cx.subscribe_in(&picker, window, move |this, _, event, window, cx| {
            this.picker = None;
            match event {
                PickerEvent::Chosen(id) => this.choose(end, id, window, cx),
                // The keyboard goes on here and not where it was before the editor came.
                PickerEvent::Closed => cx.defer_in(window, |this, window, cx| {
                    this.focus.focus(window, cx);
                }),
            }
            cx.notify();
        })
        .detach();
        self.picker = Some((end, picker));
        cx.notify();
    }

    /// Takes an entry of a list by its id, or what was typed there.
    pub fn choose(&mut self, end: End, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let called = |name: &str| AppRef {
            name: name.trim().to_owned(),
            ..AppRef::default()
        };
        match end {
            End::Source => {
                let known = find(&self.offers.sources, id).cloned();
                self.draft.source = Some(known.unwrap_or_else(|| RouteSource::App {
                    app: called(id.strip_prefix(APP).unwrap_or(id)),
                    title: None,
                }));
            }
            End::Destination => {
                let known = find(&self.offers.destinations, id).cloned();
                let typed = || match id.strip_prefix(APP) {
                    Some(name) => RouteDestination::App {
                        app: called(name),
                        keep_microphone: false,
                    },
                    None => microphone(id.strip_prefix(NEW_MICROPHONE).unwrap_or(id)),
                };
                self.draft.destination = Some(known.unwrap_or_else(typed));
            }
        }
        self.verdict = Verdict::Open;
        self.look(cx);
        let is_next = end == End::Source && self.draft.destination.is_none();
        cx.defer_in(window, move |this, window, cx| {
            if is_next {
                this.open_picker(End::Destination, true, window, cx);
            } else {
                this.focus.focus(window, cx);
            }
        });
    }

    /// The lists are as wide as the buttons that they open from.
    fn set_width(&mut self, end: End, width: Pixels, cx: &mut Context<Self>) {
        if self.widths[end as usize] == width {
            return;
        }
        self.widths[end as usize] = width;
        if let Some((_, picker)) = self.picker.as_ref().filter(|(open, _)| *open == end) {
            picker.update(cx, |picker, cx| picker.set_min_width(width, cx));
        }
        cx.notify();
    }

    fn set_draft(&mut self, change: impl FnOnce(&mut Draft), cx: &mut Context<Self>) {
        change(&mut self.draft);
        self.look(cx);
        cx.notify();
    }

    /// Makes the route, unless the router refuses it.
    pub fn save(&mut self, cx: &mut Context<Self>) {
        let Some(route) = self.draft.finished().filter(|_| self.is_ready()) else {
            return;
        };
        self.saving = true;
        cx.notify();
        let services = self.services.clone();
        let job = cx
            .background_executor()
            .spawn(async move { services.routes.save(route) });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            // Fails when the editor was closed meanwhile.
            let _ = this.update(cx, |this, cx| {
                this.saving = false;
                match result {
                    Ok(id) => cx.emit(Done(Some(id))),
                    Err(error) => {
                        let problem = match &error {
                            RouteError::Routing(error) => explain(error),
                            other => sentence(&other.to_string()),
                        };
                        this.verdict = Verdict::Bad(problem.into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The button with one end and the list behind it.
    fn render_end(
        &self,
        end: End,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = cx.tokens();
        let config = self.services.settings.get::<RoutingConfig>();
        let named = |source: RouteSource, destination: RouteDestination| {
            AudioRoute::new("", source, destination)
        };
        let nowhere = || microphone("");
        let (id, label, empty) = match end {
            End::Source => ("route-source", "The sound of", "Choose a sound"),
            End::Destination => ("route-destination", "Goes to", "Choose who hears it"),
        };
        let chosen = match end {
            End::Source => (self.draft.source.clone()).map(|source| {
                let icon = source_icon(&source);
                (icon, named(source, nowhere()).source_label(&config))
            }),
            End::Destination => (self.draft.destination.clone()).map(|destination| {
                let icon = destination_icon(&destination);
                let nothing = RouteSource::Output {
                    device: Default::default(),
                };
                let title = named(nothing, destination.clone()).destination_label();
                let title = match destination {
                    RouteDestination::Microphone { .. } => format!("Virtual microphone “{title}”"),
                    _ => title,
                };
                (icon, title)
            }),
        };
        let image = self.images[end as usize].clone();
        let is_empty = chosen.is_none();
        let (icon_name, title) = chosen.unwrap_or(("plus", empty.to_owned()));
        let title = SharedString::from(title);
        // What the two icons, the gaps and the insets of the button leave.
        let width = self.widths[end as usize];
        let room = width - u(16.0 + 14.0 + 2.0 * 8.0 + 2.0 * 16.0).to_pixels(window.rem_size());
        let full = (width > px(0.0) && is_wider(&title, room, window)).then(|| title.clone());
        let picture = match image.filter(|_| !is_empty) {
            Some(path) => img(path).size(u(16.0)).flex_none().into_any_element(),
            None => icon(icon_name, 16.0, tokens.text_secondary).into_any_element(),
        };
        let button = Button::new(id)
            .outline()
            .w_full()
            .h(u(36.0))
            .accessibility_label(format!("{label}: {title}"))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .text_size(u(text::BODY))
                    .child(picture)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(match is_empty {
                                true => tokens.text_secondary,
                                false => tokens.text,
                            })
                            .child(title),
                    )
                    .child(icon("chevrons-up-down", 14.0, tokens.text_tertiary)),
            );
        let open = self.picker.as_ref().filter(|(known, _)| *known == end);
        let this = cx.weak_entity();
        let measured = cx.weak_entity();
        let measure = canvas(
            move |bounds, window, cx| {
                let width = bounds.size.width;
                window.defer(cx, move |_, cx| {
                    // Fails when the editor is gone.
                    let _ = measured.update(cx, |this, cx| this.set_width(end, width, cx));
                });
            },
            |_, (), _, _| {},
        );
        div()
            .id(SharedString::from(format!("{id}-end")))
            .when_some(full, |field, full| {
                field.steady_tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx))
            })
            .relative()
            .child(measure.absolute().inset_0())
            .flex()
            .flex_col()
            .gap(u(4.0))
            .map(|field| match self.narrow {
                true => field.w_full(),
                false => field.flex_1().min_w_0(),
            })
            .child(note(label, cx))
            .child(picker_button(
                SharedString::from(format!("{id}-list")),
                button,
                open.map(|(_, picker)| picker.clone()),
                move |open, window, cx| {
                    // Fails when the editor is gone.
                    let _ = this.update(cx, |this, cx| this.open_picker(end, open, window, cx));
                },
                cx,
            ))
    }

    /// A choice with a switch in front of it.
    fn render_option(
        &self,
        id: &'static str,
        label: String,
        on: bool,
        cx: &Context<Self>,
        change: impl Fn(&mut Draft, bool) + 'static,
    ) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .gap(u(8.0))
            .text_size(u(text::BODY))
            .line_height(u(20.0))
            .text_color(cx.tokens().text)
            .child(
                Switch::new(id)
                    .small()
                    .checked(on)
                    .accessibility_label(label.clone())
                    .on_click(cx.listener(move |this, on: &bool, _, cx| {
                        let on = *on;
                        this.set_draft(|draft| change(draft, on), cx);
                    })),
            )
            .child(div().min_w_0().child(label))
    }

    fn render_verdict(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let tokens = cx.tokens();
        let lines: Vec<_> = match &self.verdict {
            Verdict::Open => Vec::new(),
            Verdict::Good(remarks) => {
                let remarks = remarks.iter().map(|remark| match remark.warns {
                    true => (&remark.text, "triangle-alert", tokens.warning),
                    false => (&remark.text, "info", tokens.text_tertiary),
                });
                remarks.collect()
            }
            Verdict::Bad(text) => vec![(text, "triangle-alert", tokens.danger)],
        };
        let lines = lines.into_iter().enumerate();
        lines
            .map(|(index, line)| Self::render_remark(index, line, cx))
            .collect()
    }

    fn render_remark(
        index: usize,
        (text, icon_name, color): (&SharedString, &str, Hsla),
        cx: &Context<Self>,
    ) -> AnyElement {
        let tokens = cx.tokens();
        let line = div()
            .id(("route-verdict", index))
            .role(Role::Status)
            .aria_label(text.clone())
            .test_support()
            .flex()
            .gap(u(8.0))
            .text_size(u(text::SMALL))
            .line_height(u(16.0))
            .text_color(tokens.text_secondary)
            .child(div().pt(u(1.0)).child(icon(icon_name, 14.0, color)))
            .child(div().flex_1().min_w_0().child(text.clone()));
        line.into_any_element()
    }
}

/// Asks the router about the draft.
fn judge(services: &Services, draft: &Draft) -> Verdict {
    let Some(route) = draft.finished() else {
        return Verdict::Open;
    };
    match services.routes.check(&route) {
        Err(error) => Verdict::Bad(explain(&error).into()),
        Ok(status) => {
            let mut remarks = Vec::new();
            let mut say = |text: String, warns| {
                let text = text.into();
                remarks.push(Remark { text, warns });
            };
            if let Some(warning) = status.warning {
                say(warning, true);
            }
            match &route.destination {
                RouteDestination::Microphone { name } => {
                    let text = format!("Choose “{name}” as the microphone in any application.");
                    say(text, false);
                }
                RouteDestination::App {
                    app,
                    keep_microphone: false,
                } if !is_voice(&route.source) => {
                    let config = services.settings.get::<RoutingConfig>();
                    let (app, source) = (app.label(), route.source_label(&config));
                    let text = format!(
                        "{app} hears {source} instead of your microphone: others will not hear \
                         you."
                    );
                    say(text, false);
                }
                _ => {}
            }
            if let RouteState::Waiting(what) = status.state {
                say(format!("It waits for {what}."), false);
            }
            Verdict::Good(remarks)
        }
    }
}

impl Render for RouteEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let source = self.render_end(End::Source, window, cx);
        let destination = self.render_end(End::Destination, window, cx);
        let tokens = cx.tokens();
        let is_new = self.draft.of.is_none();
        let title = match is_new {
            true => "New route",
            false => "Change the route",
        };
        let arrow = icon("arrow-right", 16.0, tokens.text_tertiary);
        let of_app = self.draft.source_app().map(|app| app.label().to_owned());
        let to_app = (self.draft.destination_app()).map(|app| app.label().to_owned());
        div()
            .id("route-editor")
            .role(Role::Group)
            .aria_label(title)
            .test_support()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" if this.picker.is_none() => cx.emit(Done(None)),
                    // The keyboard is here once both ends are chosen, and not on a button.
                    "enter" if this.focus.is_focused(window) => this.save(cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .m(u(8.0))
            .p(u(12.0))
            .flex()
            .flex_col()
            .gap(u(12.0))
            .rounded(px(radius::PANEL))
            .border_1()
            .border_color(tokens.outline)
            .bg(tokens.raised)
            .child(
                div()
                    .text_size(u(text::BODY))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(tokens.text)
                    .child(title),
            )
            .child(
                div()
                    .flex()
                    .gap(u(8.0))
                    .map(|ends| match self.narrow {
                        true => ends.flex_col(),
                        false => ends.items_end(),
                    })
                    .child(source)
                    .when(!self.narrow, |ends| {
                        ends.child(
                            div()
                                .flex_none()
                                .h(u(36.0))
                                .flex()
                                .items_center()
                                .child(arrow),
                        )
                    })
                    .child(destination),
            )
            .children(of_app.map(|app| {
                self.render_option(
                    "keep-audible",
                    format!("Keep hearing {app} where it plays now"),
                    self.draft.keep_audible,
                    cx,
                    |draft, on| draft.keep_audible = on,
                )
            }))
            .children(to_app.map(|app| {
                self.render_option(
                    "keep-microphone",
                    format!("{app} keeps hearing its microphone, too"),
                    self.draft.keeps_microphone(),
                    cx,
                    |draft, on| draft.keep_microphone = Some(on),
                )
            }))
            .children(self.render_verdict(cx))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(u(8.0))
                    .child(
                        Button::new("route-cancel")
                            .ghost()
                            .small()
                            .named("Cancel")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Done(None)))),
                    )
                    .child(
                        Button::new("route-save")
                            .primary()
                            .small()
                            .named(match is_new {
                                true => "Add route",
                                false => "Change route",
                            })
                            .disabled(!self.is_ready())
                            .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                    ),
            )
    }
}
