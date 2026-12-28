use super::cut_text::{Arranged, natural_width, use_cut};
use super::{DISABLED, ICON_GAP, ROW_INSET, RevealOnTab as _, icon};
use crate::theme::{ActiveTokens as _, Tokens, radius, text, u};
use crate::ui::SteadyTooltip as _;
use gpui_kit::base::{ElementExt as _, TestSupportExt as _};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// The background, edge and focus ring of a row in a list, the same in every list: the current row
/// has the tint of the accent whether or not the list has the keyboard, and the ring shows the
/// latter. For rows that hold more than a [`ListRow`] can.
pub fn row_frame(row: Stateful<Div>, selected: bool, tokens: &Tokens) -> Stateful<Div> {
    let ring = tokens.accent;
    let (rest, hovered, pressed) = if selected {
        (
            tokens.selected,
            tokens.selected_hover,
            tokens.selected_pressed,
        )
    } else {
        (tokens.hovered.opacity(0.0), tokens.hovered, tokens.pressed)
    };
    row.rounded(px(radius::CONTROL))
        .border_1()
        .border_color(ring.opacity(0.0))
        .bg(rest)
        .hover(move |style| style.bg(hovered))
        .active(move |style| style.bg(pressed))
        .focus_visible(move |style| style.border_color(ring))
}

/// A row of a list: icon, title, subtitle and something at the right end.
///
/// By default the row is part of a list that owns the keyboard, like the palette's. In a list
/// without that, such as a sidebar, [`Self::tab_stop`] makes each row focusable.
#[derive(IntoElement)]
pub struct ListRow {
    id: ElementId,
    icon: Option<SharedString>,
    icon_color: Option<Hsla>,
    image: Option<Arc<Path>>,
    emoji: Option<SharedString>,
    title: SharedString,
    label: Option<SharedString>,
    highlights: Vec<Range<usize>>,
    fonts: Vec<(Range<usize>, Font)>,
    subtitle: SharedString,
    detail: SharedString,
    trailing: Option<AnyElement>,
    expanded: Option<bool>,
    selected: bool,
    destructive: bool,
    disabled: bool,
    compact: bool,
    tab_stop: bool,
    has_outline: bool,
    reveals: bool,
    focus: Option<FocusHandle>,
    height: f32,
    role: Role,
    position: Option<(usize, usize)>,
    on_click: Option<ClickHandler>,
}

impl ListRow {
    /// The usual height, in design pixels.
    pub const HEIGHT: f32 = 40.0;

    /// The height in a list beside what it selects, in design pixels.
    pub const COMPACT: f32 = 36.0;
    /// The height of a row with a second line.
    pub const TWO_LINES: f32 = 52.0;

    /// A row with a title.
    pub fn new(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            icon: None,
            icon_color: None,
            image: None,
            emoji: None,
            title: title.into(),
            label: None,
            highlights: Vec::new(),
            fonts: Vec::new(),
            subtitle: SharedString::default(),
            detail: SharedString::default(),
            trailing: None,
            expanded: None,
            selected: false,
            destructive: false,
            disabled: false,
            compact: false,
            tab_stop: false,
            has_outline: false,
            reveals: false,
            focus: None,
            height: Self::HEIGHT,
            role: Role::ListBoxOption,
            position: None,
            on_click: None,
        }
    }

    /// A Lucide icon in front of the title.
    pub fn icon(mut self, name: impl Into<SharedString>) -> Self {
        self.icon = Some(name.into());
        self
    }

    /// Draws the icon in a color that says something, such as a swatch of an accent.
    pub fn icon_color(mut self, color: Option<Hsla>) -> Self {
        self.icon_color = color;
        self
    }

    /// An image file in place of the icon.
    pub fn image(mut self, path: Arc<Path>) -> Self {
        self.image = Some(path);
        self
    }

    /// An emoji in place of the icon.
    pub fn emoji(mut self, emoji: impl Into<SharedString>) -> Self {
        self.emoji = Some(emoji.into());
        self
    }

    /// What assistive technology and the tooltip of a compact row say in place of the title, when
    /// there is more to know.
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// The byte ranges of the title that match what was typed.
    pub fn highlights(mut self, ranges: Vec<Range<usize>>) -> Self {
        self.highlights = ranges;
        self
    }

    /// Other fonts for parts of the title, by their byte ranges in ascending order, such as one for
    /// emojis. There are no highlights then.
    pub fn title_fonts(mut self, fonts: Vec<(Range<usize>, Font)>) -> Self {
        self.fonts = fonts;
        self
    }

    /// Secondary text after the title.
    pub fn subtitle(mut self, subtitle: impl Into<SharedString>) -> Self {
        self.subtitle = subtitle.into();
        self
    }

    /// A quiet second line, which makes the row [as high](Self::TWO_LINES) as it takes. It is said after the
    /// title and the subtitle.
    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = detail.into();
        self.height = Self::TWO_LINES;
        self
    }

    /// What stands at the right end, such as keycaps. The title gives way to it, up to a little
    /// more than half of the row.
    pub fn trailing(mut self, trailing: impl IntoElement) -> Self {
        self.trailing = Some(trailing.into_any_element());
        self
    }

    /// Shows in front of the icon whether what belongs to the row is open below it.
    pub fn expanded(mut self, expanded: bool) -> Self {
        self.expanded = Some(expanded);
        self
    }

    /// Marks the row as the selected one.
    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// Warns that the row does something that cannot be undone.
    pub fn destructive(mut self, destructive: bool) -> Self {
        self.destructive = destructive;
        self
    }

    /// Dims the row and takes it out of reach.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Shows only the icon, and the title as its tooltip.
    pub fn compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }

    /// Lets Tab reach the row, and Enter and Space click it.
    pub fn tab_stop(mut self) -> Self {
        self.tab_stop = true;
        self.has_outline = true;
        self
    }

    /// For a list where the arrow keys move the selection, and the keyboard with it: the selected
    /// row has this handle and is a [`Self::tab_stop`]. The others are given `None`, and line up
    /// with it.
    pub fn track_focus(mut self, focus: Option<&FocusHandle>) -> Self {
        self.focus = focus.map(|focus| focus.clone().tab_index(0).tab_stop(true));
        self.tab_stop = focus.is_some();
        self.has_outline = true;
        self
    }

    /// For a narrow list: a title without enough room can be read in a tooltip, and moves sideways while the
    /// pointer is on the row or the keyboard has come to it. A short subtitle stays beside it. Not for a title with
    /// other [fonts](Self::title_fonts), and not in a [compact](Self::compact) row, which has a tooltip already.
    pub fn reveals(mut self) -> Self {
        self.reveals = true;
        self
    }

    /// Another height, in design pixels.
    pub fn height(mut self, height: f32) -> Self {
        self.height = height;
        self
    }

    /// What the row is to assistive technology; an option of a list box by default.
    pub fn role(mut self, role: Role) -> Self {
        self.role = role;
        self
    }

    /// The place of the row in its list, from 0, and the length of the list. Virtual lists need it,
    /// because assistive technology sees only the rows that exist.
    pub fn position(mut self, index: usize, count: usize) -> Self {
        self.position = Some((index, count));
        self
    }

    /// What a click does.
    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

/// The least room for a subtitle, in design pixels. With less there is none.
const MIN_SUBTITLE: f32 = 48.0;
const LINE_HEIGHT: f32 = 20.0;

impl RenderOnce for ListRow {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = cx.tokens();
        let (selected, disabled, compact) = (self.selected, self.disabled, self.compact);
        let ring = tokens.accent;
        let (rest, hovered, pressed) = if selected {
            (
                tokens.selected,
                tokens.selected_hover,
                tokens.selected_pressed,
            )
        } else {
            (tokens.hovered.opacity(0.0), tokens.hovered, tokens.pressed)
        };
        let title_color = if self.destructive {
            tokens.danger
        } else {
            tokens.text
        };
        let icon_color = self.icon_color.unwrap_or(if self.destructive {
            tokens.danger
        } else if selected {
            tokens.text
        } else {
            tokens.text_secondary
        });
        let has_detail = !self.detail.is_empty();
        let label = self.label.unwrap_or_else(|| match has_detail {
            true if self.subtitle.is_empty() => format!("{}. {}", self.title, self.detail).into(),
            true => format!("{}, {}. {}", self.title, self.subtitle, self.detail).into(),
            false => self.title.clone(),
        });
        let highlight = HighlightStyle {
            font_weight: Some(FontWeight::BOLD),
            ..Default::default()
        };
        let reveals = self.reveals && !compact && self.fonts.is_empty();
        let cut = reveals.then(|| use_cut(self.id.clone(), window, cx));
        let mut offset = px(0.0);
        let arranged: Option<Arranged> = cut.as_ref().and_then(|cut| {
            let style = window.text_style();
            let mut runs = Vec::new();
            let mut at = 0;
            for range in &self.highlights {
                runs.push(style.to_run(range.start - at));
                let run = style.to_run(range.len());
                let font = run.font.clone().bold();
                runs.push(TextRun { font, ..run });
                at = range.end;
            }
            runs.push(style.to_run(self.title.len() - at));
            runs.retain(|run| run.len > 0);
            let size = u(text::BODY);
            let title = natural_width(&self.title, &runs, size, window);
            let quiet = [style.to_run(self.subtitle.len())];
            let quiet = match self.subtitle.is_empty() {
                true => px(0.0),
                false => natural_width(&self.subtitle, &quiet, size, window),
            };
            // One pixel more, or rounding would cut a text that has its room.
            let more = |width: Pixels| match width > px(0.0) {
                true => width.ceil() + px(1.0),
                false => width,
            };
            let arranged = cut.read(cx).arrange(more(title), more(quiet), window)?;
            // In a list that gives the keyboard to its row, a selected one may have been so for long.
            let is_looked_at = match &self.focus {
                Some(focus) => focus.is_focused(window),
                None => selected,
            };
            offset = cut.update(cx, |cut, cx| {
                cut.offset(&self.title, arranged.hidden, is_looked_at, window, cx)
            });
            Some(arranged)
        });
        let whole = arranged
            .filter(|it| it.hidden > px(0.0) || it.is_quiet_cut)
            .map(|_| match self.subtitle.is_empty() {
                true => self.title.clone(),
                false => format!("{} \u{b7} {}", self.title, self.subtitle).into(),
            });
        let tokens = cx.tokens();
        let title = StyledText::new(self.title.clone());
        let title = if self.fonts.is_empty() {
            title.with_highlights(self.highlights.into_iter().map(|range| (range, highlight)))
        } else {
            let mut style = window.text_style();
            style.color = title_color;
            let mut runs = Vec::new();
            let mut at = 0;
            for (range, font) in self.fonts {
                if range.start > at {
                    runs.push(style.to_run(range.start - at));
                }
                at = range.end;
                let run = style.to_run(range.len());
                runs.push(TextRun { font, ..run });
            }
            if at < self.title.len() {
                runs.push(style.to_run(self.title.len() - at));
            }
            title.with_runs(runs)
        };

        div()
            .id(self.id)
            .role(self.role)
            .aria_label(label.clone())
            .aria_selected(selected)
            .aria_disabled(disabled)
            .when_some(self.expanded, |this, expanded| this.aria_expanded(expanded))
            .when_some(self.position, |this, (index, count)| {
                this.aria_position_in_set(index + 1).aria_size_of_set(count)
            })
            .test_support()
            .h(u(self.height))
            .w_full()
            .flex_none()
            .flex()
            .items_center()
            .gap(u(ICON_GAP))
            .px(u(ROW_INSET))
            .rounded(px(radius::CONTROL))
            .text_size(u(text::BODY))
            .line_height(u(LINE_HEIGHT))
            .bg(rest)
            .when(disabled, |this| this.opacity(DISABLED))
            .when(!disabled, |this| {
                this.hover(|style| style.bg(hovered))
                    .active(|style| style.bg(pressed))
            })
            .when_some(self.focus.filter(|_| !disabled), |this, focus| {
                this.track_focus(&focus)
            })
            .when(self.has_outline, |this| {
                this.border_1().border_color(ring.opacity(0.0))
            })
            .when(self.tab_stop, |this| {
                this.when(!disabled, |this| this.tab_index(0))
                    .focus_visible(|style| style.border_color(ring))
            })
            .when_some(self.expanded, |this, expanded| {
                let name = match expanded {
                    true => "chevron-down",
                    false => "chevron-right",
                };
                this.child(icon(name, 14.0, tokens.text_tertiary))
            })
            .when_some(self.icon, |this, name| {
                this.child(icon(&name, 16.0, icon_color))
            })
            .when_some(self.image, |this, path| {
                this.child(img(path).size(u(16.0)).flex_none())
            })
            .when_some(self.emoji, |this, emoji| {
                this.child(
                    div()
                        .size(u(16.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .overflow_hidden()
                        .child(emoji),
                )
            })
            .when(compact, |this| {
                this.justify_center()
                    .px_0()
                    .steady_tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
            })
            .when(!compact, |this| {
                let color = match selected {
                    true => tokens.text_secondary,
                    false => tokens.text_tertiary,
                };
                let detail = has_detail.then(|| {
                    div()
                        .truncate()
                        .text_size(u(text::SMALL))
                        .line_height(u(16.0))
                        .text_color(color)
                        .child(self.detail)
                });
                // One line high: a subtitle without room wraps to the second, out of sight.
                let line = div()
                    .id("text")
                    .test_support()
                    .w_full()
                    .min_w_0()
                    .h(u(LINE_HEIGHT))
                    .overflow_hidden()
                    .flex()
                    .gap_x(u(ICON_GAP));
                let title_box = div().text_color(title_color).overflow_hidden();
                let subtitle = (!self.subtitle.is_empty())
                    .then(|| div().truncate().text_color(color).child(self.subtitle));
                let line = match arranged {
                    None => line
                        .flex_wrap()
                        .content_start()
                        .child(title_box.max_w_full().truncate().child(title))
                        .children(subtitle.map(|it| it.flex_1().min_w(u(MIN_SUBTITLE)))),
                    Some(at) => line
                        .child(title_box.id("title").flex_none().w(at.title).map(|this| {
                            match offset > px(0.0) {
                                true => this.child(
                                    div()
                                        .id("moving")
                                        .test_support()
                                        .relative()
                                        .left(-offset)
                                        .w(at.title + at.hidden)
                                        .whitespace_nowrap()
                                        .child(title),
                                ),
                                false => this.truncate().child(title),
                            }
                        }))
                        .children(
                            subtitle
                                .filter(|_| at.quiet > px(0.0))
                                .map(|it| it.flex_none().w(at.quiet)),
                        ),
                };
                let line = match cut.clone() {
                    None => line.into_any_element(),
                    Some(cut) => line
                        .on_prepaint(move |bounds, _, cx| {
                            cut.update(cx, |cut, cx| cut.measured(bounds.size.width, cx));
                        })
                        .into_any_element(),
                };
                this.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(line)
                        .children(detail),
                )
                .children(self.trailing.map(|trailing| {
                    div()
                        .id("trailing")
                        .test_support()
                        .flex_none()
                        .max_w(relative(0.6))
                        .overflow_hidden()
                        .flex()
                        .child(trailing)
                }))
            })
            .when_some(whole, |this, whole| {
                this.steady_tooltip(move |window, cx| Tooltip::new(whole.clone()).build(window, cx))
            })
            .when_some(cut, |this, cut| {
                this.on_hover(move |is_hovered, _, cx| {
                    cut.update(cx, |cut, cx| cut.hovered(*is_hovered, cx));
                })
            })
            .when_some(self.on_click.filter(|_| !disabled), |this, handler| {
                this.on_click(handler)
            })
            .reveal_on_tab()
    }
}
