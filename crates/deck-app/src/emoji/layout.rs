//! What is where in the picker, without drawing it.

use deck_emoji::style::Style;
use gpui_kit::SharedString;
use std::ops::Range;

/// Something to pick.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Item {
    /// What is delivered.
    pub text: SharedString,
    /// What stands for a text that cannot be seen, or that no font here has.
    pub label: Option<SharedString>,
    pub of: Of,
}

/// What an [`Item`] is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Of {
    /// An entry of the catalog, by its index.
    Entry(usize),
    /// The query in a style.
    Styled(&'static Style),
}

impl Item {
    pub fn entry(&self) -> Option<usize> {
        match self.of {
            Of::Entry(index) => Some(index),
            Of::Styled(_) => None,
        }
    }
}

/// How the items of a section are laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Shape {
    /// One cell each.
    Cells,
    /// Several cells each, for kaomoji.
    Wide,
    /// A row each.
    Rows,
}

impl Shape {
    /// How many items are beside each other where `columns` cells are.
    fn per_line(self, columns: usize) -> usize {
        match self {
            Self::Cells => columns.max(1),
            Self::Wide => (columns / 4).max(1),
            Self::Rows => 1,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Section {
    /// Identifies it for the rail: the id of a category, or a name of its own.
    pub id: &'static str,
    pub title: SharedString,
    pub shape: Shape,
    /// Its items, as indices into [`Layout::items`].
    pub items: Range<usize>,
}

/// A line of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Line {
    /// The title of a section, by its index.
    Header(usize),
    Items {
        section: usize,
        items: Range<usize>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    Left,
    Right,
    Up,
    Down,
}

/// The sections, broken into lines of a certain width.
#[derive(Debug, Default)]
pub(super) struct Layout {
    pub sections: Vec<Section>,
    pub items: Vec<Item>,
    pub lines: Vec<Line>,
    pub columns: usize,
}

impl Layout {
    /// Adds a section, unless it is empty.
    pub fn push(&mut self, id: &'static str, title: &str, shape: Shape, items: Vec<Item>) {
        if items.is_empty() {
            return;
        }
        let start = self.items.len();
        self.items.extend(items);
        self.sections.push(Section {
            id,
            title: title.to_owned().into(),
            shape,
            items: start..self.items.len(),
        });
    }

    /// Breaks the sections into lines of `columns` cells.
    pub fn arrange(&mut self, columns: usize) {
        self.columns = columns;
        self.lines.clear();
        for (index, section) in self.sections.iter().enumerate() {
            self.lines.push(Line::Header(index));
            let per_line = section.shape.per_line(columns);
            let starts = section.items.clone().step_by(per_line);
            self.lines.extend(starts.map(|start| Line::Items {
                section: index,
                items: start..(start + per_line).min(section.items.end),
            }));
        }
    }

    /// How many items fit beside each other in this section.
    pub fn per_line(&self, section: usize) -> usize {
        self.sections[section].shape.per_line(self.columns)
    }

    /// The line an item is in.
    pub fn line_of(&self, item: usize) -> usize {
        // Headers belong to the items behind them, so that the lines are in order.
        let after = self.lines.partition_point(|line| match line {
            Line::Header(section) => self.sections[*section].items.start <= item,
            Line::Items { items, .. } => items.start <= item,
        });
        after.saturating_sub(1)
    }

    /// The first item of the section with this id.
    pub fn first_of(&self, id: &str) -> Option<usize> {
        let section = self.sections.iter().find(|section| section.id == id)?;
        Some(section.items.start)
    }

    /// The items of the section with this id.
    pub fn items_of(&self, id: &str) -> Option<Range<usize>> {
        let section = self.sections.iter().find(|section| section.id == id)?;
        Some(section.items.clone())
    }

    /// The section an item belongs to.
    pub fn section_of(&self, item: usize) -> Option<&Section> {
        let mut sections = self.sections.iter();
        sections.find(|section| section.items.contains(&item))
    }

    /// The section a line belongs to.
    pub fn section_at(&self, line: usize) -> Option<&Section> {
        let (Line::Header(section) | Line::Items { section, .. }) = self.lines.get(line)?;
        self.sections.get(*section)
    }

    /// Where an arrow key leads from `item`. `aim` is where in the line, from 0 to 1, the way up or
    /// down began, so that it goes straight over a line that is short.
    pub fn step(&self, item: usize, step: Step, aim: &mut Option<f32>) -> usize {
        let last = self.items.len().saturating_sub(1);
        match step {
            Step::Left => {
                *aim = None;
                item.saturating_sub(1)
            }
            Step::Right => {
                *aim = None;
                (item + 1).min(last)
            }
            Step::Up | Step::Down => {
                let line = self.line_of(item);
                let Some(Line::Items { section, items }) = self.lines.get(line) else {
                    return item;
                };
                let place = (item - items.start) as f32 + 0.5;
                let aim = *aim.get_or_insert(place / self.per_line(*section) as f32);
                let is_items = |line: &usize| matches!(self.lines[*line], Line::Items { .. });
                let next = if step == Step::Up {
                    (0..line).rev().find(is_items)
                } else {
                    (line + 1..self.lines.len()).find(is_items)
                };
                let Some(Line::Items { section, items }) = next.map(|line| &self.lines[line])
                else {
                    return item;
                };
                let place = (aim * self.per_line(*section) as f32) as usize;
                items.start + place.min(items.len() - 1)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(count: usize) -> Vec<Item> {
        (0..count)
            .map(|index| Item {
                text: index.to_string().into(),
                label: None,
                of: Of::Entry(index),
            })
            .collect()
    }

    /// Two sections of cells, 8 to a line, then kaomoji, 2 to a line, then rows.
    fn layout() -> Layout {
        let mut layout = Layout::default();
        layout.push("a", "A", Shape::Cells, items(10));
        layout.push("nothing", "Nothing", Shape::Cells, Vec::new());
        layout.push("b", "B", Shape::Cells, items(8));
        layout.push("c", "C", Shape::Wide, items(3));
        layout.push("d", "D", Shape::Rows, items(2));
        layout.arrange(8);
        layout
    }

    #[test]
    fn lines_hold_what_fits() {
        let layout = layout();
        let items = |section, items| Line::Items { section, items };
        assert_eq!(
            layout.lines,
            [
                Line::Header(0),
                items(0, 0..8),
                items(0, 8..10),
                Line::Header(1),
                items(1, 10..18),
                Line::Header(2),
                items(2, 18..20),
                items(2, 20..21),
                Line::Header(3),
                items(3, 21..22),
                items(3, 22..23),
            ]
        );
        assert_eq!(layout.first_of("b"), Some(10));
        assert_eq!(layout.first_of("nothing"), None);
        let lines: Vec<_> = [0, 7, 8, 9, 10, 17, 18, 20, 21, 22]
            .map(|item| layout.line_of(item))
            .into();
        assert_eq!(lines, [1, 1, 2, 2, 4, 4, 6, 7, 9, 10]);
        assert_eq!(layout.section_at(5).unwrap().id, "c");
        assert_eq!(layout.section_at(4).unwrap().id, "b");
        assert!(layout.section_at(99).is_none());
    }

    #[test]
    fn arrow_keys_go_straight_over_short_lines_and_headers() {
        let layout = layout();
        let mut aim = None;
        let mut item = 5;
        let mut way = Vec::new();
        for _ in 0..7 {
            item = layout.step(item, Step::Down, &mut aim);
            way.push(item);
        }
        // The second line has two items, and the kaomoji are four cells wide.
        assert_eq!(way, [9, 15, 19, 20, 21, 22, 22]);
        for _ in 0..7 {
            item = layout.step(item, Step::Up, &mut aim);
        }
        assert_eq!(item, 5);
        assert_eq!(layout.step(0, Step::Left, &mut aim), 0);
        assert_eq!(aim, None);
        assert_eq!(layout.step(9, Step::Right, &mut aim), 10);
        assert_eq!(layout.step(22, Step::Right, &mut aim), 22);
    }

    #[test]
    fn nothing_is_a_layout_too() {
        let mut layout = Layout::default();
        layout.arrange(0);
        assert!(layout.lines.is_empty());
        assert_eq!(layout.step(0, Step::Down, &mut None), 0);
        assert_eq!(layout.step(0, Step::Right, &mut None), 0);
    }
}
