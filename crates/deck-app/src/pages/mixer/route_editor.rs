//! Making a route, or giving one other ends: where the sound comes from, who hears it, and what
//! happens to what is heard there now.

use super::route_choices::{
    Draft, Offer, Offers, destination_icon, explain, image_of, look, microphone, source_icon,
};
use super::widgets::note;
use crate::pages::macros::picker::{Choice, Picker, PickerEvent, picker_button};
use crate::services::{RouteError, Services, sentence};
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{Named as _, Switch, icon};
use deck_routing::{AppRef, AudioRoute, RouteDestination, RouteSource, RouteState, RoutingConfig};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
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

/// The editor is done.
pub struct Done;

/// What is known about the draft as it is.
#[derive(Debug, Clone, PartialEq, Default)]
enum Verdict {
    /// An end is missing, or the router has not answered yet.
    #[default]
    Open,
    /// It can be made; with what is good to know.
    Good(SharedString, bool),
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
    verdict: Verdict,
    /// Counts the questions to the router; an answer to an older one is not wanted.
    turn: usize,
    /// It is being saved.
    saving: bool,
    narrow: bool,
    focus: FocusHandle,
}

impl EventEmitter<Done> for RouteEditor {}

/// The entries that can be chosen, and a sentence about the others.
fn sorted<T>(offers: &[Offer<T>]) -> (Vec<Choice>, Option<SharedString>) {
    let (good, bad): (Vec<_>, Vec<_>) = offers.iter().partition(|offer| offer.problem.is_none());
    let left_out = bad.first().and_then(|first| {
        let title = &first.choice.title;
        let problem = first.problem.as_ref()?;
        Some(match bad.len() {
            1 => format!("{title} is not offered: {problem}"),
            count => format!("{count} are not offered. {title}: {problem}"),
        })
    });
    let good = good.into_iter().map(|offer| offer.choice.clone());
    (good.collect(), left_out.map(Into::into))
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
        matches!(self.verdict, Verdict::Good(..)) && !self.saving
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
            let source = match &draft.source {
                Some(RouteSource::App { app, .. }) => Some(app),
                _ => None,
            };
            let destination = match &draft.destination {
                Some(RouteDestination::App { app, .. }) => Some(app),
                _ => None,
            };
            let images = [image(source), image(destination)];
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

    fn choices(&self, end: End) -> (Vec<Choice>, Option<SharedString>) {
        match end {
            End::Source => sorted(&self.offers.sources),
            End::Destination => sorted(&self.offers.destinations),
        }
    }

    fn fill_picker(&mut self, cx: &mut Context<Self>) {
        let Some((end, picker)) = &self.picker else {
            return;
        };
        let (choices, left_out) = self.choices(*end);
        picker.update(cx, |picker, cx| {
            picker.set_choices(choices, cx);
            if let Some(left_out) = left_out {
                picker.set_note(left_out, cx);
            }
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
        let (choices, left_out) = self.choices(end);
        let (label, verb) = match end {
            End::Source => ("Search applications and devices", "Application called"),
            End::Destination => ("Search, or name a new microphone", "New microphone called"),
        };
        let picker = cx.new(|cx| {
            let picker = Picker::new(label, choices, window, cx);
            picker.with_free_text(verb).with_note(left_out)
        });
        cx.subscribe_in(&picker, window, move |this, _, event, window, cx| {
            this.picker = None;
            if let PickerEvent::Chosen(id) = event {
                this.choose(end, id, window, cx);
            }
            cx.notify();
        })
        .detach();
        self.picker = Some((end, picker));
        cx.notify();
    }

    /// Takes an entry of a list by its id, or what was typed there.
    pub fn choose(&mut self, end: End, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        match end {
            End::Source => {
                let known = find(&self.offers.sources, id).cloned();
                self.draft.source = Some(known.unwrap_or_else(|| RouteSource::App {
                    app: AppRef {
                        name: id.trim().to_owned(),
                        binary: String::new(),
                    },
                    title: None,
                }));
            }
            End::Destination => {
                let known = find(&self.offers.destinations, id).cloned();
                self.draft.destination = Some(known.unwrap_or_else(|| microphone(id)));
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
                    Ok(_) => cx.emit(Done),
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
    fn render_end(&self, end: End, cx: &Context<Self>) -> impl IntoElement {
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
        div()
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

    fn render_verdict(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let tokens = cx.tokens();
        let (text, icon_name, color) = match &self.verdict {
            Verdict::Open => return None,
            Verdict::Good(text, _) if text.is_empty() => return None,
            Verdict::Good(text, true) => (text, "triangle-alert", tokens.warning),
            Verdict::Good(text, false) => (text, "info", tokens.text_tertiary),
            Verdict::Bad(text) => (text, "triangle-alert", tokens.danger),
        };
        let line = div()
            .id("route-verdict")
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
        Some(line.into_any_element())
    }
}

/// Asks the router about the draft.
fn judge(services: &Services, draft: &Draft) -> Verdict {
    let Some(route) = draft.finished() else {
        return Verdict::Open;
    };
    match services.routes.check(&route) {
        Err(error) => Verdict::Bad(explain(&error).into()),
        Ok(status) => match (status.warning, status.state) {
            (Some(warning), _) => Verdict::Good(warning.into(), true),
            (None, RouteState::Waiting(what)) => {
                Verdict::Good(format!("It waits for {what}.").into(), false)
            }
            (None, _) => match &route.destination {
                RouteDestination::Microphone { name } => {
                    let text = format!("Choose “{name}” as the microphone in any application.");
                    Verdict::Good(text.into(), false)
                }
                _ => Verdict::Good(SharedString::default(), false),
            },
        },
    }
}

impl Render for RouteEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens();
        let is_new = self.draft.of.is_none();
        let title = match is_new {
            true => "New route",
            false => "Change the route",
        };
        let arrow = icon("arrow-right", 16.0, tokens.text_tertiary);
        let of_app = match &self.draft.source {
            Some(RouteSource::App { app, .. }) => Some(app.label().to_owned()),
            _ => None,
        };
        let to_app = match &self.draft.destination {
            Some(RouteDestination::App { app, .. }) => Some(app.label().to_owned()),
            _ => None,
        };
        div()
            .id("route-editor")
            .role(Role::Group)
            .aria_label(title)
            .test_support()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" if this.picker.is_none() => cx.emit(Done),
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
                    .child(self.render_end(End::Source, cx))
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
                    .child(self.render_end(End::Destination, cx)),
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
                    self.draft.keep_microphone,
                    cx,
                    |draft, on| draft.keep_microphone = on,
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
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Done))),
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
