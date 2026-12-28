//! Making a rule, or changing one: in the grid, where the rule stands.

use super::devices::Cell;
use super::*;
use crate::pages::app_router::route_choices::installed;
use crate::pages::mixer::widgets::note;
use crate::palette::app_image;
use crate::theme::radius;
use crate::ui::picker::{Choice, Picker, PickerEvent, picker_button};
use crate::ui::{Named as _, Segmented, Switch, icon};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;

/// What a rule is about, as the editor offers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum About {
    App,
    Launcher,
    /// Only for a rule that is one already.
    Role,
    /// The same.
    Title,
}

impl About {
    fn of(rule: &RoutingRule) -> Self {
        match rule.field {
            MatchField::Role => Self::Role,
            MatchField::Media => Self::Title,
            _ if rule.with_children => Self::Launcher,
            _ => Self::App,
        }
    }

    fn title(self, narrow: bool) -> &'static str {
        match self {
            Self::App => "Application",
            Self::Launcher if narrow => "And what it starts",
            Self::Launcher => "Application and what it starts",
            Self::Role => "Media role",
            Self::Title => "Title",
        }
    }
}

/// How many applications are told by name.
const MOST_NAMED: usize = 4;

/// A rule that is being made or changed. Nothing is kept before it is saved.
pub(super) struct RuleEditor {
    /// The rule that is changed, which is `first` then. `None` for a new one.
    of: Option<RuleOwner>,
    /// How it was at the start.
    first: RoutingRule,
    draft: RoutingRule,
    /// The device whose grid it is in, whatever device is chosen meanwhile.
    home: DeviceRef,
    name: Entity<InputState>,
    /// The list of applications, while it is open.
    picker: Option<Entity<Picker>>,
    _typing: Subscription,
}

impl RuleEditor {
    pub fn home(&self) -> &DeviceRef {
        &self.home
    }

    /// The rule that is changed.
    pub fn owner(&self) -> Option<RuleOwner> {
        self.of
    }

    /// The default rule that this is, for as long as nothing but its device was changed.
    fn default(&self) -> Option<&'static str> {
        let Some(RuleOwner::Default(id)) = self.of else {
            return None;
        };
        let is_same = self.draft
            == RoutingRule {
                target: self.draft.target.clone(),
                ..self.first.clone()
            };
        is_same.then_some(id)
    }

    /// Another rule is gone from this place.
    pub fn removed(&mut self, at: usize) {
        match &mut self.of {
            Some(RuleOwner::User(index)) if *index > at => *index -= 1,
            // It is made anew when it is saved.
            Some(RuleOwner::User(index)) if *index == at => self.of = None,
            _ => {}
        }
    }

    /// Whether something was typed or chosen that is not saved.
    pub fn is_changed(&self) -> bool {
        self.draft != self.first
    }

    fn is_ready(&self) -> bool {
        !self.draft.pattern.trim().is_empty()
    }

    /// The kinds to choose from. Those that need no choice are only offered to a rule that has them.
    fn kinds(&self) -> Vec<About> {
        let first = About::of(&self.first);
        let mut kinds = vec![About::App, About::Launcher];
        if !kinds.contains(&first) {
            kinds.push(first);
        }
        kinds
    }

    fn set_about(&mut self, about: About) {
        if about == About::of(&self.draft) {
            return;
        }
        if about == About::of(&self.first) {
            // Also what the page has no control for.
            self.draft.field = self.first.field;
            self.draft.with_children = self.first.with_children;
            return;
        }
        let is_app = |field| !matches!(field, MatchField::Role | MatchField::Media);
        if !is_app(self.draft.field) {
            self.draft.field = match is_app(self.first.field) {
                true => self.first.field,
                false => MatchField::App,
            };
        }
        self.draft.with_children = about == About::Launcher;
    }

    /// Takes what is in the field. "steam/*" is for Steam and what it starts.
    fn set_text(&mut self, text: &str) {
        if text == self.first.pattern {
            // As it was, with everything around it.
            self.draft.pattern = self.first.pattern.clone();
            return;
        }
        let text = text.trim();
        let launcher = text.strip_suffix("/*").map(str::trim);
        match launcher.filter(|name| !name.is_empty()) {
            Some(name) if matches!(About::of(&self.draft), About::App | About::Launcher) => {
                self.set_about(About::Launcher);
                self.draft.pattern = name.to_owned();
            }
            _ => self.draft.pattern = text.to_owned(),
        }
    }
}

impl Apps {
    /// Opens the editor for a new rule, below the device that the keyboard is at, or the first one.
    pub fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.down.is_some() || !self.is_known {
            return;
        }
        let listed = self.listed();
        let has_keyboard = |device: &&DeviceRef| {
            self.sections.get(*device).is_some_and(|section| {
                section.row.contains_focused(window, cx)
                    || section.tiles.contains_focused(window, cx)
            })
        };
        let here = listed.iter().find(has_keyboard).cloned();
        let first = || {
            let mut channels = self.config.channels.iter();
            let channel = channels.find(|channel| channel.enabled)?;
            Some(DeviceRef::Channel(channel.id.clone()))
        };
        let device = here.or_else(first).unwrap_or(DeviceRef::Default);
        self.add_to(&device, window, cx);
    }

    /// Opens the editor for a new rule that leads to this device.
    pub(super) fn add_to(
        &mut self,
        device: &DeviceRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Whoever records from the microphone is what it is for.
        let records = match device {
            DeviceRef::Microphone => true,
            DeviceRef::Device(name) => {
                let graph = &self.known.graph;
                graph.device(Direction::Playback, name).is_none()
                    && graph.device(Direction::Recording, name).is_some()
            }
            _ => false,
        };
        let rule = match records {
            true => RoutingRule::recording("", device.clone()),
            false => RoutingRule::playback("", device.clone()),
        };
        self.open_editor(None, rule, window, cx);
    }

    /// Opens the editor for a rule.
    pub fn edit(&mut self, owner: RuleOwner, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(rule) = rule_in(&self.config, owner) {
            self.open_editor(Some(owner), rule, window, cx);
        }
    }

    /// Opens the editor for a new rule that begins like this one.
    pub(super) fn duplicate(
        &mut self,
        owner: RuleOwner,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(mut rule) = rule_in(&self.config, owner) {
            // That the defaults are off says nothing about a rule of the user's.
            rule.enabled |= matches!(owner, RuleOwner::Default(_));
            self.open_editor(None, rule, window, cx);
        }
    }

    fn open_editor(
        &mut self,
        of: Option<RuleOwner>,
        rule: RoutingRule,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // What was typed is not thrown away for another one.
        if self.editor.as_ref().is_some_and(RuleEditor::is_changed) {
            self.focus_editor(window, cx);
            return;
        }
        let pattern = rule.pattern.clone();
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Spotify, or *chrom* for each with that in its name")
                .default_value(pattern)
        });
        let typing = cx.subscribe_in(&name, window, |this, name, event, window, cx| {
            match event {
                InputEvent::Change => {
                    let text = name.read(cx).value();
                    if let Some(editor) = &mut this.editor {
                        editor.set_text(&text);
                    }
                }
                InputEvent::PressEnter { .. } => this.save(window, cx),
                _ => return,
            }
            cx.notify();
        });
        self.editor = Some(RuleEditor {
            of,
            home: rule.target.clone(),
            first: rule.clone(),
            draft: rule,
            name,
            picker: None,
            _typing: typing,
        });
        self.focus_editor(window, cx);
    }

    fn focus_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &self.editor else { return };
        let (home, name) = (editor.home.clone(), editor.name.clone());
        self.section(&home, cx).open = true;
        self.wanted = Some(Place::Editor);
        cx.defer_in(window, move |_, window, cx| {
            name.update(cx, |name, cx| name.focus(window, cx));
        });
        cx.notify();
    }

    /// Gives up what is being edited.
    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.editor.take() else {
            return;
        };
        let cell = editor.owner().map_or(Cell::Add, Cell::Rule);
        match self.listed().contains(&editor.home) {
            true => self.focus_cell(&editor.home, cell, window, cx),
            // It was only there for the editor.
            false => {
                if let Some(last) = self.listed().last() {
                    self.focus_row(last, window, cx);
                }
            }
        }
        cx.notify();
    }

    /// Keeps the rule and leads to it. One that was not changed stays as it is.
    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.editor.as_ref().is_some_and(RuleEditor::is_ready) {
            return;
        }
        let Some(editor) = self.editor.take() else {
            return;
        };
        if let (Some(owner @ RuleOwner::Default(id)), Some(_)) = (editor.of, editor.default()) {
            if editor.is_changed() {
                self.move_default(id, editor.draft.target, cx);
            }
            return self.show_rule(owner, window, cx);
        }
        let (mut rule, mut at) = (editor.draft, None);
        self.configure("The rule was not saved", cx, |config| {
            let rules = &mut config.rules;
            // It may stand somewhere else by now, or be gone.
            let known = match editor.of {
                Some(RuleOwner::User(index)) => {
                    let is_here = rules.get(index) == Some(&editor.first);
                    is_here
                        .then_some(index)
                        .or_else(|| rules.iter().position(|known| *known == editor.first))
                }
                // The new one takes its place, also when all of them are switched on later.
                Some(RuleOwner::Default(id)) => {
                    config.default_rules.off.insert(id.to_owned());
                    rule.enabled = true;
                    None
                }
                None => None,
            };
            let index = match known {
                Some(index) if rules[index].kind() == rule.kind() => {
                    rules[index] = rule;
                    index
                }
                known => {
                    if let Some(index) = known {
                        rules.remove(index);
                    }
                    // Behind one for more applications it would never decide.
                    let index = rule.place_in(rules);
                    rules.insert(index, rule);
                    index
                }
            };
            at = Some(index);
        });
        if let Some(at) = at {
            self.show_rule(RuleOwner::User(at), window, cx);
        }
        cx.notify();
    }

    /// Changes what is being edited.
    fn revise(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut RuleEditor)) {
        if let Some(editor) = &mut self.editor {
            change(editor);
        }
        cx.notify();
    }

    /// Opens the list of applications, or closes it.
    fn open_names(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        if !open {
            editor.picker = None;
            cx.notify();
            return;
        }
        let direction = editor.draft.direction;
        let running = running(&self.known.graph, direction);
        let picker = cx.new(|cx| {
            let choices = running.clone();
            Picker::new("Search applications", choices, window, cx).with_free_text("Use")
        });
        cx.subscribe_in(&picker, window, |this, _, event, window, cx| {
            let Some(editor) = &mut this.editor else {
                return;
            };
            editor.picker = None;
            let name = editor.name.clone();
            if let PickerEvent::Chosen(chosen) = event {
                editor.set_text(chosen);
                name.update(cx, |name, cx| name.set_value(chosen.clone(), window, cx));
            }
            cx.defer_in(window, move |_, window, cx| {
                name.update(cx, |name, cx| name.focus(window, cx));
            });
            cx.notify();
        })
        .detach();
        editor.picker = Some(picker.clone());
        // Looks at the disk at times.
        let services = self.services.clone();
        let job = cx.background_executor().spawn(async move {
            let mut all = running;
            for app in installed(&services).iter() {
                if !all
                    .iter()
                    .any(|known| known.title.eq_ignore_ascii_case(&app.name))
                {
                    all.push(Choice {
                        id: app.name.clone(),
                        title: app.name.clone().into(),
                        icon: "app-window".into(),
                        image: app_image(app),
                        section: "Installed applications".into(),
                        ..Choice::default()
                    });
                }
            }
            all
        });
        cx.spawn(async move |_, cx| {
            let choices = job.await;
            picker.update(cx, |picker, cx| picker.set_choices(choices, cx));
        })
        .detach();
        cx.notify();
    }

    /// The applications that the rule is about now, each once.
    fn matching(&self, rule: &RoutingRule, default: Option<&'static str>) -> Vec<String> {
        // It knows more names than the one in the field.
        let default = default.and_then(default_rule);
        let rule = RoutingRule {
            enabled: true,
            ..rule.clone()
        };
        let is_about = |stream: Subject| match default {
            Some(default) => default.matches(stream),
            None => rule.matches(stream),
        };
        let mut names: Vec<String> = Vec::new();
        for stream in self.known.graph.streams(rule.direction) {
            let name = program_name(app_name(stream));
            if is_routable(stream, std::process::id())
                && is_about(Subject::new(stream, &self.known.families))
                && !names.iter().any(|known| known == name)
            {
                names.push(name.to_owned());
            }
        }
        names.sort_by_key(|name| name.to_lowercase());
        names
    }

    fn matches_text(&self, rule: &RoutingRule, default: Option<&'static str>) -> Option<String> {
        if rule.pattern.trim().is_empty() {
            return None;
        }
        let names = self.matching(rule, default);
        Some(match (names.len(), rule.direction) {
            (0, Direction::Playback) => "Nothing that plays now matches.".into(),
            (0, Direction::Recording) => "Nothing that records now matches.".into(),
            (count, _) if count > MOST_NAMED => {
                let named = names[..MOST_NAMED].join(", ");
                format!("Matches now: {named} and {} more", count - MOST_NAMED)
            }
            _ => format!("Matches now: {}", names.join(", ")),
        })
    }

    pub(super) fn render_editor(
        &self,
        _: &Window,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let editor = self.editor.as_ref()?;
        let tokens = cx.tokens();
        let (draft, narrow) = (&editor.draft, self.narrow);
        let about = About::of(draft);
        let title = match editor.of {
            Some(_) => "Change the rule",
            None => "New rule",
        };
        // The label at the left, or above on a narrow page.
        let field = |label: &'static str, control: AnyElement| {
            let label = div()
                .flex_none()
                .text_size(u(text::BODY))
                .line_height(u(20.0))
                .text_color(tokens.text_secondary)
                .child(label);
            div()
                .flex()
                .map(|field| match narrow {
                    true => field.flex_col().gap(u(4.0)),
                    false => field.items_center().gap(u(12.0)),
                })
                .child(match narrow {
                    true => label,
                    false => label.w(u(88.0)),
                })
                .child(div().flex_1().min_w_0().flex().child(control))
        };
        let kinds = editor.kinds();
        let this = cx.weak_entity();
        let offered = kinds.clone();
        let kind = Segmented::new(
            "rule-about",
            "What the rule applies to",
            kinds.iter().map(|kind| kind.title(narrow).into()).collect(),
            kinds.iter().position(|kind| *kind == about),
        )
        .on_change(move |index, _, cx| {
            let about = offered[index];
            // Fails only while the window is being closed.
            let _ = this.update(cx, |this, cx| this.revise(cx, |e| e.set_about(about)));
        });
        // A microphone is played into as well.
        let can_turn = editor.of.is_none() && draft.target == DeviceRef::Microphone;
        let sound = can_turn.then(|| {
            let this = cx.weak_entity();
            let options = [Direction::Recording, Direction::Playback];
            Segmented::new(
                "rule-direction",
                "Which sound the rule is about",
                vec!["What it records".into(), "What it plays".into()],
                options.iter().position(|one| *one == draft.direction),
            )
            .on_change(move |index, _, cx| {
                // Fails only while the window is being closed.
                let _ = this.update(cx, |this, cx| {
                    this.revise(cx, |editor| editor.draft.direction = options[index]);
                });
            })
        });
        let label = match about {
            About::App | About::Launcher => "Name",
            About::Role => "Role",
            About::Title => "Title",
        };
        let names = matches!(about, About::App | About::Launcher).then(|| {
            let trigger = Button::new("rule-names")
                .outline()
                .small()
                .icon(icon("chevrons-up-down", 14.0, tokens.text_secondary))
                .tooltip("Choose an application")
                .accessibility_label("Choose an application");
            let this = cx.weak_entity();
            picker_button(
                "rule-names-list",
                trigger,
                editor.picker.clone(),
                move |open, window, cx| {
                    // Fails only while the window is being closed.
                    let _ = this.update(cx, |this, cx| this.open_names(open, window, cx));
                },
                cx,
            )
        });
        let name = div()
            .w_full()
            .flex()
            .items_center()
            .gap(u(4.0))
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&editor.name)
                        .id("rule-name")
                        .aria_label(label)
                        .small()
                        .text_size(u(text::BODY)),
                ),
            )
            .children(names);
        let compared = match draft.field {
            MatchField::Name => Some("Compares only the name of the application, not its program."),
            MatchField::Binary => {
                Some("Compares only the program of the application, not its name.")
            }
            _ => None,
        };
        let is_default = matches!(editor.of, Some(RuleOwner::Default(_)));
        let whose = is_default.then(|| match editor.default() {
            Some(_) => "This is a default. It stays one with another device.",
            None => "This is a default. Saving makes it your rule.",
        });
        let this = cx.weak_entity();
        let (direction, target) = (draft.direction, draft.target.clone());
        let device_label = match direction {
            Direction::Playback => "Plays into",
            Direction::Recording => "Records",
        };
        let device = picker(
            "rule-device",
            device_label,
            name_in(&self.config, &self.known.graph, &target),
            Some(220.0),
            tokens.text,
            1,
            cx,
        )
        .dropdown_menu(move |menu, _, cx| match this.upgrade() {
            Some(this) => Self::target_menu(
                &this,
                menu,
                direction,
                Some(&target),
                cx,
                |this, device, _, cx| this.revise(cx, |editor| editor.draft.target = device),
            ),
            None => menu,
        });
        let able = self.known.capabilities.as_ref();
        let is_copy = draft.mode == RouteMode::Copy;
        let can_copy =
            able.is_some_and(|able| able.port_links) && draft.target != DeviceRef::Default;
        let copy = (is_copy || can_copy).then(|| {
            let label = match direction {
                Direction::Playback => "Also keep it where it plays",
                Direction::Recording => "Also keep what it records",
            };
            div()
                .flex()
                .items_center()
                .gap(u(8.0))
                .text_size(u(text::BODY))
                .line_height(u(20.0))
                .text_color(tokens.text)
                .child(
                    Switch::new("rule-copy")
                        .small()
                        .checked(is_copy)
                        .accessibility_label(label)
                        .on_click(cx.listener(|this, on: &bool, _, cx| {
                            let mode = match on {
                                true => RouteMode::Copy,
                                false => RouteMode::Move,
                            };
                            this.revise(cx, |editor| editor.draft.mode = mode);
                        })),
                )
                .child(div().min_w_0().child(label))
        });
        let matches = self.matches_text(draft, editor.default()).map(|text| {
            note(text.clone(), cx)
                .id("rule-matches")
                .role(Role::Status)
                .aria_label(text)
                .test_support()
        });
        let panel = div()
            .id("rule-editor")
            .role(Role::Group)
            .aria_label(title)
            .test_support()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let has_list = (this.editor.as_ref()).is_some_and(|editor| editor.picker.is_some());
                if event.keystroke.key == "escape" && !has_list {
                    this.cancel(window, cx);
                    cx.stop_propagation();
                }
            }))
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
            .child(field("Applies to", kind.into_any_element()))
            .children(sound.map(|sound| field("Sound", sound.into_any_element())))
            .child(field(label, name.into_any_element()))
            .children(compared.map(|text| note(text, cx)))
            .children(whose.map(|text| note(text, cx)))
            .child(field(device_label, device.into_any_element()))
            .children(copy)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(u(8.0))
                    .child(div().flex_1().min_w_0().children(matches))
                    .child(
                        Button::new("rule-cancel")
                            .ghost()
                            .small()
                            .named("Cancel")
                            .on_click(cx.listener(|this, _, window, cx| this.cancel(window, cx))),
                    )
                    .child(
                        Button::new("rule-save")
                            .primary()
                            .small()
                            .named("Save")
                            .disabled(!editor.is_ready())
                            .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                    ),
            );
        Some(panel)
    }
}

/// The applications that play or record now, to choose from.
fn running(graph: &Graph, direction: Direction) -> Vec<Choice> {
    let mut names: BTreeSet<&str> = BTreeSet::new();
    let streams = graph.streams(direction);
    for stream in streams.filter(|stream| is_routable(stream, std::process::id())) {
        names.insert(program_name(app_name(stream)));
    }
    let section = match direction {
        Direction::Playback => "Playing now",
        Direction::Recording => "Recording now",
    };
    let names = names.into_iter().filter(|name| !name.is_empty());
    names
        .map(|name| Choice {
            id: name.to_owned(),
            title: name.to_owned().into(),
            icon: "app-window".into(),
            section: section.into(),
            ..Choice::default()
        })
        .collect()
}
