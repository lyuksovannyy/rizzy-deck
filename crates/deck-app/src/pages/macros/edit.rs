//! Changing the action tree of a macro, by the paths of its actions.
//!
//! A list is named by the [`ActionPath`] that leads into it, which is the path of its first action
//! without the last index: [`ActionPath::root`] for a whole phase, the path of an
//! [`Action::Repeat`] for what it repeats, and that of an [`Action::IfFocused`] followed by the
//! branch.
//!
//! The macro model knows no disabled actions. Here one is an [`Action::Repeat`] that runs the
//! action zero times: the engine skips it, the file stays readable for everything else, and the
//! page shows the action itself, dimmed.

use deck_macros::{Action, ActionPath, Macro, PathSegment, Phase, RepeatCount};

/// A line of the list of actions.
#[derive(Debug, Clone, PartialEq)]
pub enum Line<'a> {
    /// An action.
    Action {
        path: ActionPath,
        depth: usize,
        /// The action itself, also when it is disabled.
        action: &'a Action,
        enabled: bool,
    },
    /// The title of a branch of an [`Action::IfFocused`].
    Branch { title: &'static str, depth: usize },
    /// The end of a list, where actions are added.
    End {
        list: ActionPath,
        index: usize,
        depth: usize,
    },
}

/// The lines of one phase.
pub fn lines(makro: &Macro, phase: Phase) -> Vec<Line<'_>> {
    let mut lines = Vec::new();
    push_lines(
        makro.actions(phase),
        &ActionPath::root(phase),
        0,
        &mut lines,
    );
    lines
}

fn push_lines<'a>(
    actions: &'a [Action],
    list: &ActionPath,
    depth: usize,
    lines: &mut Vec<Line<'a>>,
) {
    for (index, action) in actions.iter().enumerate() {
        let path = child(list, index);
        let inner = disabled(action);
        lines.push(Line::Action {
            path: path.clone(),
            depth,
            action: inner.unwrap_or(action),
            enabled: inner.is_none(),
        });
        if inner.is_some() {
            continue;
        }
        match action {
            Action::Repeat { actions, .. } => push_lines(actions, &path, depth + 1, lines),
            Action::IfFocused {
                then, otherwise, ..
            } => {
                for (title, segment, actions) in [
                    ("In these apps", PathSegment::Then, then),
                    ("Everywhere else", PathSegment::Otherwise, otherwise),
                ] {
                    lines.push(Line::Branch {
                        title,
                        depth: depth + 1,
                    });
                    push_lines(actions, &joined(&path, segment), depth + 1, lines);
                }
            }
            _ => {}
        }
    }
    lines.push(Line::End {
        list: list.clone(),
        index: actions.len(),
        depth,
    });
}

/// The action inside, if this one is disabled.
pub fn disabled(action: &Action) -> Option<&Action> {
    match action {
        Action::Repeat {
            count: RepeatCount::Times(0),
            actions,
        } => match actions.as_slice() {
            [action] => Some(action),
            _ => None,
        },
        _ => None,
    }
}

/// The macro as the validator should see it: without the disabled actions, but with every other
/// action at its place.
pub fn without_disabled(makro: &Macro) -> Macro {
    fn clean(actions: &mut [Action]) {
        for action in actions {
            if disabled(action).is_some() {
                *action = Action::Comment {
                    text: String::new(),
                };
                continue;
            }
            match action {
                Action::Repeat { actions, .. } => clean(actions),
                Action::IfFocused {
                    then, otherwise, ..
                } => {
                    clean(then);
                    clean(otherwise);
                }
                _ => {}
            }
        }
    }
    let mut makro = makro.clone();
    clean(&mut makro.press);
    clean(&mut makro.release);
    makro
}

fn joined(path: &ActionPath, segment: PathSegment) -> ActionPath {
    let mut path = path.clone();
    path.segments.push(segment);
    path
}

/// The path of an action of a list.
pub fn child(list: &ActionPath, index: usize) -> ActionPath {
    joined(list, PathSegment::Index(index))
}

/// The list that an action is in, and its place there.
pub fn split(path: &ActionPath) -> Option<(ActionPath, usize)> {
    let mut list = path.clone();
    match list.segments.pop() {
        Some(PathSegment::Index(index)) => Some((list, index)),
        _ => None,
    }
}

/// Whether `path` is `parent` or inside of it.
fn is_within(path: &ActionPath, parent: &ActionPath) -> bool {
    path.phase == parent.phase && path.segments.starts_with(&parent.segments)
}

fn list_mut<'a>(makro: &'a mut Macro, list: &ActionPath) -> Option<&'a mut Vec<Action>> {
    let mut actions = match list.phase {
        Phase::Press => &mut makro.press,
        Phase::Release => &mut makro.release,
    };
    let mut segments = list.segments.iter().peekable();
    while let Some(segment) = segments.next() {
        let PathSegment::Index(index) = segment else {
            return None;
        };
        actions = match actions.get_mut(*index)? {
            Action::Repeat { actions, .. } => actions,
            Action::IfFocused {
                then, otherwise, ..
            } => match segments.next()? {
                PathSegment::Then => then,
                PathSegment::Otherwise => otherwise,
                PathSegment::Index(_) => return None,
            },
            _ => return None,
        };
    }
    Some(actions)
}

/// The number of actions in a list.
fn len(makro: &Macro, list: &ActionPath) -> Option<usize> {
    // Reading needs no copy, but the paths are only walked once this way.
    list_mut(&mut makro.clone(), list).map(|actions| actions.len())
}

/// Puts actions into a list and returns the path of the first one.
pub fn insert(
    makro: &mut Macro,
    list: &ActionPath,
    index: usize,
    actions: Vec<Action>,
) -> Option<ActionPath> {
    let target = list_mut(makro, list)?;
    let index = index.min(target.len());
    target.splice(index..index, actions);
    Some(child(list, index))
}

/// What choosing an action adds: a press comes with its release right after it, so that nothing stays
/// held by mistake.
pub fn with_release(action: Action) -> Vec<Action> {
    let release = match &action {
        Action::KeyDown { key } => Some(Action::KeyUp { key: *key }),
        Action::MouseDown { button } => Some(Action::MouseUp { button: *button }),
        _ => None,
    };
    std::iter::once(action).chain(release).collect()
}

/// [`replace`], and when a press gets another key or button, the release right after it that let the
/// old one go lets the new one go.
pub fn replace_with_release(makro: &mut Macro, path: &ActionPath, new: Action) -> Option<()> {
    let old = makro.action_at(path)?.clone();
    let release = match (&old, &new) {
        (Action::KeyDown { key: old }, Action::KeyDown { key: new }) if old != new => {
            Some((Action::KeyUp { key: *old }, Action::KeyUp { key: *new }))
        }
        (Action::MouseDown { button: old }, Action::MouseDown { button: new }) if old != new => {
            Some((
                Action::MouseUp { button: *old },
                Action::MouseUp { button: *new },
            ))
        }
        _ => None,
    };
    replace(makro, path, new)?;
    if let Some((was, now)) = release
        && let Some((list, index)) = split(path)
        && let Some(next) = action_mut(makro, &child(&list, index + 1))
        && *next == was
    {
        *next = now;
    }
    Some(())
}

/// Takes an action out.
pub fn remove(makro: &mut Macro, path: &ActionPath) -> Option<Action> {
    let (list, index) = split(path)?;
    let actions = list_mut(makro, &list)?;
    (index < actions.len()).then(|| actions.remove(index))
}

/// Puts another action in the place of one, which stays disabled if it was.
pub fn replace(makro: &mut Macro, path: &ActionPath, new: Action) -> Option<()> {
    let place = action_mut(makro, path)?;
    if disabled(place).is_some() {
        set_disabled(place, new);
    } else {
        *place = new;
    }
    Some(())
}

fn action_mut<'a>(makro: &'a mut Macro, path: &ActionPath) -> Option<&'a mut Action> {
    let (list, index) = split(path)?;
    list_mut(makro, &list)?.get_mut(index)
}

fn set_disabled(place: &mut Action, action: Action) {
    *place = Action::Repeat {
        count: RepeatCount::Times(0),
        actions: vec![action],
    };
}

/// Disables an action, or enables it again.
pub fn toggle_enabled(makro: &mut Macro, path: &ActionPath) -> Option<()> {
    let place = action_mut(makro, path)?;
    let action = std::mem::replace(place, Action::Stop);
    if disabled(&action).is_none() {
        set_disabled(place, action);
    } else if let Action::Repeat { mut actions, .. } = action {
        *place = actions.pop()?;
    }
    Some(())
}

/// Moves an action in front of the one at `index` of `list`, both as they are before the move.
/// Returns its new path, or `None` if it would end up inside itself.
pub fn move_to(
    makro: &mut Macro,
    from: &ActionPath,
    list: &ActionPath,
    index: usize,
) -> Option<ActionPath> {
    if is_within(list, from) || index > len(makro, list)? {
        return None;
    }
    let (from_list, from_index) = split(from)?;
    let action = remove(makro, from)?;
    let mut target = child(list, index);
    // What came after it in its list has moved up.
    let depth = from_list.segments.len();
    if is_within(&target, &from_list)
        && let Some(PathSegment::Index(place)) = target.segments.get_mut(depth)
        && *place > from_index
    {
        *place -= 1;
    }
    let (list, index) = split(&target)?;
    insert(makro, &list, index, vec![action])
}

/// Moves an action up or down among its neighbors. At the end of a block it leaves the block.
pub fn step(makro: &mut Macro, path: &ActionPath, down: bool) -> Option<ActionPath> {
    let (list, index) = split(path)?;
    if down {
        if index + 1 < len(makro, &list)? {
            return move_to(makro, path, &list, index + 2);
        }
        if list.segments.last() == Some(&PathSegment::Then) {
            let other = sibling_branch(&list, PathSegment::Otherwise);
            return move_to(makro, path, &other, 0);
        }
        return leave(makro, path);
    }
    if index > 0 {
        return move_to(makro, path, &list, index - 1);
    }
    if list.segments.last() == Some(&PathSegment::Otherwise) {
        let other = sibling_branch(&list, PathSegment::Then);
        let end = len(makro, &other)?;
        return move_to(makro, path, &other, end);
    }
    let (outer, place) = split(&block_of(&list)?)?;
    move_to(makro, path, &outer, place)
}

fn sibling_branch(list: &ActionPath, branch: PathSegment) -> ActionPath {
    let mut other = list.clone();
    other.segments.pop();
    joined(&other, branch)
}

/// The action whose list this is; `None` for a whole phase.
fn block_of(list: &ActionPath) -> Option<ActionPath> {
    let mut block = list.clone();
    if !matches!(block.segments.last()?, PathSegment::Index(_)) {
        block.segments.pop();
    }
    Some(block)
}

/// Moves an action out of the block it is in, to right after it.
pub fn leave(makro: &mut Macro, path: &ActionPath) -> Option<ActionPath> {
    let (list, _) = split(path)?;
    let (outer, place) = split(&block_of(&list)?)?;
    move_to(makro, path, &outer, place + 1)
}

/// Moves an action to the end of the block right above it.
pub fn enter(makro: &mut Macro, path: &ActionPath) -> Option<ActionPath> {
    let (list, index) = split(path)?;
    let above = child(&list, index.checked_sub(1)?);
    let into = match makro.action_at(&above)? {
        action if disabled(action).is_some() => return None,
        Action::Repeat { .. } => above,
        Action::IfFocused { otherwise, .. } if !otherwise.is_empty() => {
            joined(&above, PathSegment::Otherwise)
        }
        Action::IfFocused { .. } => joined(&above, PathSegment::Then),
        _ => return None,
    };
    let end = len(makro, &into)?;
    move_to(makro, path, &into, end)
}

/// The action that takes the place of one that is deleted, to select it: the next one, or the last.
pub fn after_removal(makro: &Macro, path: &ActionPath) -> Option<ActionPath> {
    let (list, index) = split(path)?;
    match len(makro, &list)? {
        0 => block_of(&list),
        count => Some(child(&list, index.min(count - 1))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_press_comes_with_its_release_and_the_release_follows_its_key() {
        use deck_core::keys::Key;
        let pair = with_release(Action::KeyDown { key: Key::A });
        assert_eq!(
            pair,
            [
                Action::KeyDown { key: Key::A },
                Action::KeyUp { key: Key::A }
            ]
        );
        assert_eq!(with_release(Action::KeyUp { key: Key::A }).len(), 1);
        assert_eq!(with_release(Action::Comment { text: "a".into() }).len(), 1);

        let mut makro = Macro::new("Pair");
        // The last release is of another press, and stays.
        makro.press = pair
            .into_iter()
            .chain([Action::KeyUp { key: Key::A }])
            .collect();
        let first = child(&ActionPath::root(Phase::Press), 0);
        replace_with_release(&mut makro, &first, Action::KeyDown { key: Key::B }).unwrap();
        assert_eq!(
            makro.press,
            [
                Action::KeyDown { key: Key::B },
                Action::KeyUp { key: Key::B },
                Action::KeyUp { key: Key::A }
            ]
        );
        // A release of another key is left alone.
        makro.press[1] = Action::KeyUp { key: Key::C };
        replace_with_release(&mut makro, &first, Action::KeyDown { key: Key::D }).unwrap();
        assert_eq!(makro.press[1], Action::KeyUp { key: Key::C });
    }

    fn note(text: &str) -> Action {
        Action::Comment { text: text.into() }
    }

    /// a, repeat { b, c }, if { d } else { e }, f
    fn sample() -> Macro {
        let mut makro = Macro::new("Sample");
        makro.press = vec![
            note("a"),
            Action::Repeat {
                count: RepeatCount::Times(2),
                actions: vec![note("b"), note("c")],
            },
            Action::IfFocused {
                apps: vec!["x".into()],
                then: vec![note("d")],
                otherwise: vec![note("e")],
            },
            note("f"),
        ];
        makro
    }

    /// The tree in the notation of [`sample`].
    fn text(actions: &[Action]) -> String {
        let words: Vec<String> = actions
            .iter()
            .map(|action| match action {
                Action::Comment { text } => text.clone(),
                Action::Repeat { actions, .. } => format!("[{}]", text(actions)),
                Action::IfFocused {
                    then, otherwise, ..
                } => format!("<{}|{}>", text(then), text(otherwise)),
                other => other.summary(),
            })
            .collect();
        words.join(" ")
    }

    fn at(segments: &[PathSegment]) -> ActionPath {
        ActionPath {
            phase: Phase::Press,
            segments: segments.to_vec(),
        }
    }

    use PathSegment::{Index as I, Otherwise, Then};

    /// Makes a change of the sample; returns the result, and what is at the path returned.
    fn change(
        change: impl FnOnce(&mut Macro) -> Option<ActionPath>,
    ) -> Option<(String, Option<String>)> {
        let mut makro = sample();
        let path = change(&mut makro)?;
        let found = makro.action_at(&path).map(Action::summary);
        Some((text(&makro.press), found))
    }

    #[test]
    fn drops_land_where_they_were_aimed() {
        let cases = [
            // Within a list, in both directions.
            (at(&[I(0)]), at(&[]), 4, "[b c] <d|e> f a", "a"),
            (at(&[I(3)]), at(&[]), 0, "f a [b c] <d|e>", "f"),
            (at(&[I(0)]), at(&[]), 1, "a [b c] <d|e> f", "a"),
            // Into blocks behind it, whose paths change by the removal.
            (at(&[I(0)]), at(&[I(1)]), 1, "[b a c] <d|e> f", "a"),
            (
                at(&[I(0)]),
                at(&[I(2), Otherwise]),
                1,
                "[b c] <d|e a> f",
                "a",
            ),
            // Out of a block, and from one into another.
            (at(&[I(1), I(0)]), at(&[]), 0, "b a [c] <d|e> f", "b"),
            (
                at(&[I(1), I(1)]),
                at(&[I(2), Then]),
                0,
                "a [b] <c d|e> f",
                "c",
            ),
        ];
        for (from, list, index, expected, moved) in cases {
            let result = change(|makro| move_to(makro, &from, &list, index));
            assert_eq!(result, Some((expected.into(), Some(moved.into()))));
        }
    }

    #[test]
    fn a_block_does_not_go_into_itself() {
        let block = at(&[I(1)]);
        assert_eq!(change(|m| move_to(m, &block, &block, 0)), None);
        let branch = at(&[I(2), Then]);
        assert_eq!(change(|m| move_to(m, &at(&[I(2)]), &branch, 0)), None);
        assert_eq!(change(|m| move_to(m, &at(&[I(0)]), &at(&[]), 9)), None);
    }

    #[test]
    fn steps_leave_blocks_at_their_ends() {
        let steps = [
            (at(&[I(0)]), true, "[b c] a <d|e> f"),
            (at(&[I(3)]), false, "a [b c] f <d|e>"),
            (at(&[I(1), I(0)]), false, "a b [c] <d|e> f"),
            (at(&[I(1), I(1)]), true, "a [b] c <d|e> f"),
            (at(&[I(2), Then, I(0)]), true, "a [b c] <|d e> f"),
            (at(&[I(2), Otherwise, I(0)]), false, "a [b c] <d e|> f"),
            (at(&[I(2), Otherwise, I(0)]), true, "a [b c] <d|> e f"),
        ];
        for (path, down, expected) in steps {
            let result = change(|makro| step(makro, &path, down));
            assert_eq!(result.unwrap().0, expected, "{path} down={down}");
        }
        assert_eq!(change(|makro| step(makro, &at(&[I(0)]), false)), None);
        assert_eq!(change(|makro| step(makro, &at(&[I(3)]), true)), None);
    }

    #[test]
    fn actions_enter_and_leave_blocks() {
        let result = change(|makro| enter(makro, &at(&[I(3)])));
        assert_eq!(result.unwrap().0, "a [b c] <d|e f>");
        let result = change(|makro| leave(makro, &at(&[I(1), I(0)])));
        assert_eq!(result.unwrap().0, "a [c] b <d|e> f");
        assert_eq!(change(|makro| enter(makro, &at(&[I(1)]))), None);
        assert_eq!(change(|makro| leave(makro, &at(&[I(1)]))), None);
    }

    #[test]
    fn a_disabled_action_keeps_its_place_and_is_not_validated() {
        let mut makro = sample();
        let path = at(&[I(1)]);
        toggle_enabled(&mut makro, &path).unwrap();
        let lines_now = lines(&makro, Phase::Press);
        let dimmed: Vec<_> = lines_now
            .iter()
            .filter(|line| matches!(line, Line::Action { enabled: false, .. }))
            .collect();
        assert_eq!(dimmed.len(), 1);
        assert!(matches!(
            dimmed[0],
            Line::Action {
                action: Action::Repeat {
                    count: RepeatCount::Times(2),
                    ..
                },
                ..
            }
        ));
        assert_eq!(without_disabled(&makro).press[1], note(""));
        assert_eq!(text(&without_disabled(&makro).press[2..]), "<d|e> f");

        // An edit leaves it disabled.
        replace(&mut makro, &path, note("new")).unwrap();
        assert_eq!(disabled(&makro.press[1]), Some(&note("new")));
        toggle_enabled(&mut makro, &path).unwrap();
        assert_eq!(text(&makro.press), "a new <d|e> f");
    }

    #[test]
    fn every_list_has_an_end_to_add_to() {
        let makro = sample();
        let ends: Vec<_> = lines(&makro, Phase::Press)
            .into_iter()
            .filter_map(|line| match line {
                Line::End { list, index, .. } => Some((list, index)),
                _ => None,
            })
            .collect();
        assert_eq!(
            ends,
            [
                (at(&[I(1)]), 2),
                (at(&[I(2), Then]), 1),
                (at(&[I(2), Otherwise]), 1),
                (at(&[]), 4)
            ]
        );
        for (list, index) in ends {
            let mut makro = makro.clone();
            let path = insert(&mut makro, &list, index, vec![note("new")]).unwrap();
            assert_eq!(makro.action_at(&path), Some(&note("new")));
        }
    }

    #[test]
    fn the_selection_stays_near_a_deleted_action() {
        let mut makro = sample();
        remove(&mut makro, &at(&[I(1), I(1)])).unwrap();
        assert_eq!(
            after_removal(&makro, &at(&[I(1), I(1)])),
            Some(at(&[I(1), I(0)]))
        );
        remove(&mut makro, &at(&[I(1), I(0)])).unwrap();
        assert_eq!(after_removal(&makro, &at(&[I(1), I(0)])), Some(at(&[I(1)])));
    }
}
