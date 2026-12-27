//! What to fix, in which layout, and the keys that do it.

use crate::Unchanged;
use crate::vault::{Job, Keys, Slot};
use deck_core::keys::{Key, Modifiers};
use deck_core::shortcut::Shortcut;
use deck_input::Stroke;
use deck_layout::{Context, Cycle, Layout, LayoutId, Look, Table, TypedChoice, choose_typed};

/// Which keys to press again, and in which layout.
pub(crate) struct Plan {
    /// How many of the last keys.
    pub(crate) last: usize,
    /// The layouts to try, by their places. The first one now, the others with the next presses, and
    /// finally the original one. `None` if the keys are from two layouts, so that there is no single
    /// one to go back to.
    pub(crate) cycle: Option<Cycle<usize>>,
    pub(crate) target: usize,
}

/// Decides what to do with what was typed.
pub(crate) fn decide(
    job: &mut Job,
    layouts: &[Layout],
    active: usize,
    context: &Context,
) -> Result<Plan, Unchanged> {
    let slots = job.keys.as_slice();
    for (typed, slot) in job.typed.iter_mut().zip(slots) {
        *typed = slot.typed();
    }
    let len = slots.len();
    let Some(last) = slots.last() else {
        return Err(Unchanged::SameInAllLayouts);
    };
    let (source, source_at) = (last.layout, usize::from(last.layout));
    let mut context = context.clone();
    context.active = layouts.get(active).map(|layout| layout.id.clone());
    let start = run_start(slots, len);
    let choose = |from: usize, to: usize, layout: usize| match layouts.get(layout) {
        Some(layout) => choose_typed(&job.typed[from..to], &layout.id, layouts, &context),
        None => TypedChoice::default(),
    };
    let place = |id: &LayoutId| layouts.iter().position(|layout| layout.id == *id);
    let choice = choose(start, len, source_at);

    // Switched by hand, and typed on.
    if start > 0 && source_at == active && choice.look != Look::Wrong {
        let before = run_start(slots, start);
        let earlier = choose(before, start, usize::from(slots[start - 1].layout));
        let is_spaces = slots[start..]
            .iter()
            .all(|slot| slot.typed().key == Key::Space);
        let is_to_here = earlier.targets.first().and_then(place) == Some(usize::from(source));
        if is_to_here && (earlier.look == Look::Wrong || is_spaces) {
            return Ok(Plan {
                last: earlier.last + len - start,
                cycle: None,
                target: active,
            });
        }
    }

    let targets: Vec<usize> = choice.targets.iter().filter_map(place).collect();
    let Some(target) = targets.first().copied() else {
        let is_usable =
            |layout: &&Layout| layout.table().is_some() && !context.skipped.contains(&layout.id);
        return Err(if layouts.iter().filter(is_usable).count() < 2 {
            Unchanged::OnlyOneLayout
        } else {
            Unchanged::SameInAllLayouts
        });
    };
    Ok(Plan {
        last: choice.last,
        cycle: Cycle::new(targets, source_at),
        target,
    })
}

/// Where the last keys begin that were typed in one layout.
fn run_start(slots: &[Slot], end: usize) -> usize {
    let Some(last) = end.checked_sub(1) else {
        return 0;
    };
    let layout = slots[last].layout;
    let other = slots[..last].iter().rposition(|slot| slot.layout != layout);
    other.map_or(0, |at| at + 1)
}

/// Writes the keys down: first `erase` times Backspace, then what gives the same keys in the layout of
/// `table`, given whether Caps Lock is on now. Returns how many strokes, and whether each key gives
/// exactly one character there, so that they can be taken back the same way.
pub(crate) fn write_strokes(
    job: &mut Job,
    erase: usize,
    table: &Table,
    caps_lock: bool,
) -> (usize, bool) {
    let mut count = 0;
    let mut push = |stroke| {
        if let Some(place) = job.strokes.get_mut(count) {
            *place = stroke;
            count += 1;
        }
    };
    for _ in 0..erase {
        push(BACKSPACE);
    }
    let mut is_plain = true;
    for slot in job.keys.as_slice() {
        let typed = slot.typed();
        let mut stroke = slot.stroke();
        // Caps Lock acts on letters only, and that is another set of keys in each layout.
        let is_letter = table.level(typed.key, false, stroke.alt_gr, true).shift();
        stroke.shift ^= is_letter && typed.caps_lock != caps_lock;
        let level = table.level(typed.key, stroke.shift, stroke.alt_gr, caps_lock);
        let out = table.get(typed.key, level);
        is_plain &= out.is_some_and(|out| out.as_char().is_some());
        push(stroke);
    }
    (count, is_plain)
}

pub(crate) const BACKSPACE: Stroke = Stroke {
    key: Key::Backspace,
    shift: false,
    alt_gr: false,
};

/// Whether one of the strokes is a shortcut of the deck.
pub(crate) fn runs_shortcut(strokes: &[Stroke], shortcuts: &[Shortcut]) -> bool {
    strokes.iter().any(|stroke| {
        let shift = if stroke.shift {
            Modifiers::SHIFT
        } else {
            Modifiers::NONE
        };
        // Some systems take AltGr for Ctrl and Alt.
        let alt_gr = [Modifiers::ALT, Modifiers::CTRL.union(Modifiers::ALT)];
        let alt_gr = if stroke.alt_gr {
            &alt_gr[..]
        } else {
            &[Modifiers::NONE]
        };
        let mut with = alt_gr.iter().map(|it| it.union(shift));
        with.any(|modifiers| shortcuts.contains(&Shortcut::new(modifiers, stroke.key)))
    })
}

/// What is missing in the text after so many of the strokes were pressed: whatever was deleted and not
/// typed. The first `erase` ones are Backspaces.
pub(crate) fn unfinished(
    strokes: &[Stroke],
    erase: usize,
    pressed: usize,
    caps_lock: bool,
    rest: &mut Keys,
) {
    rest.clear();
    let from = if pressed < erase {
        // The last ones went first.
        strokes.len().saturating_sub(pressed)
    } else {
        pressed
    };
    for stroke in strokes.get(from..).unwrap_or_default() {
        rest.push(Slot::of(*stroke, caps_lock));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::Protected;
    use deck_layout::Out;
    use deck_layout::testing::{de, nl, ru, us, us_intl};

    /// Types a text in a layout, by its place.
    fn typed(job: &mut Job, layouts: &[Layout], text: &str, layout: usize, caps_lock: bool) {
        let table = layouts[layout].table().unwrap();
        for c in text.chars() {
            let found = table.iter().find_map(|(key, level, out)| {
                let shift = level.shift();
                let is_it = out.as_char() == Some(c) && !level.alt_gr();
                // Undo what Caps Lock does.
                let level = table.level(key, shift, false, caps_lock);
                is_it.then_some((key, level))
            });
            let (key, level) = found.unwrap();
            let slot = Slot::new(key, level, caps_lock, layout as u8, 0);
            job.keys.push(slot);
        }
    }

    fn text(strokes: &[Stroke], table: &Table, caps_lock: bool) -> String {
        let chars = strokes.iter().map(|stroke| {
            let level = table.level(stroke.key, stroke.shift, stroke.alt_gr, caps_lock);
            table.get(stroke.key, level).and_then(Out::as_char).unwrap()
        });
        chars.collect()
    }

    struct Fixed {
        last: usize,
        text: String,
        target: usize,
        has_cycle: bool,
    }

    fn fix(layouts: &[Layout], runs: &[(&str, usize)], active: usize) -> Result<Fixed, Unchanged> {
        let mut job = Protected::<Job>::new().unwrap();
        for (run, layout) in runs {
            typed(&mut job, layouts, run, *layout, false);
        }
        let plan = decide(&mut job, layouts, active, &Context::default())?;
        let len = job.keys.as_slice().len();
        job.keys.drop_first(len - plan.last);
        let table = layouts[plan.target].table().unwrap();
        let (count, _) = write_strokes(&mut job, plan.last, table, false);
        assert!(count == plan.last * 2);
        assert!(job.strokes[..plan.last].iter().all(|it| *it == BACKSPACE));
        Ok(Fixed {
            last: plan.last,
            text: text(&job.strokes[plan.last..count], table, false),
            target: plan.target,
            has_cycle: plan.cycle.is_some(),
        })
    }

    #[test]
    fn the_examples_are_typed_again() {
        let layouts = [us(), ru()];
        let fixed = fix(&layouts, &[("ghbdtn vbh", 0)], 0).unwrap();
        assert!(fixed.last == 10 && fixed.text == "привет мир" && fixed.target == 1);
        let fixed = fix(&layouts, &[("Ghbdtn ", 0)], 0).unwrap();
        assert!(fixed.text == "Привет " && fixed.has_cycle);
        let layouts = [ru(), us(), nl()];
        let fixed = fix(&layouts, &[("рфддщ цукудв!", 0)], 0).unwrap();
        assert!(fixed.text == "hallo wereld!" && fixed.target == 2);
        let fixed = fix(&[us(), ru()], &[("ghbdtn world", 0)], 0).unwrap();
        assert!(fixed.last == 5, "only the last word");
    }

    #[test]
    fn a_switch_by_hand_is_the_target() {
        let layouts = [us(), de(), ru()];
        let fixed = fix(&layouts, &[("ghbdtn", 0)], 2).unwrap();
        assert!(fixed.text == "привет" && fixed.target == 2);
        for (run, all) in [("мир", "привет мир"), (" ", "привет  ")] {
            let fixed = fix(&layouts, &[("ghbdtn ", 0), (run, 2)], 2).unwrap();
            assert!(fixed.text == all && fixed.target == 2 && !fixed.has_cycle);
        }
        // The earlier text was right, so it is about the last word.
        let fixed = fix(&layouts, &[("hello ", 0), ("руддщ", 2)], 2).unwrap();
        assert!(fixed.last == 5 && fixed.text == "hello");
    }

    #[test]
    fn nothing_to_do_says_why() {
        let one = fix(&[us()], &[("ghbdtn", 0)], 0);
        assert!(matches!(one, Err(Unchanged::OnlyOneLayout)));
        let same = fix(&[us(), ru()], &[("123", 0)], 0);
        assert!(matches!(same, Err(Unchanged::SameInAllLayouts)));
        let none = fix(&[us(), ru()], &[], 0);
        assert!(matches!(none, Err(Unchanged::SameInAllLayouts)));
    }

    #[test]
    fn caps_lock_may_have_changed_since() {
        let layouts = [us(), ru()];
        let ru = layouts[1].table().unwrap();
        for (was_on, is_on) in [(true, true), (true, false), (false, true)] {
            let mut job = Protected::<Job>::new().unwrap();
            // The bracket is no letter on the US layout, and one on the Russian.
            let word = if was_on { "GHBDTN[" } else { "ghbdtn[" };
            typed(&mut job, &layouts, word, 0, was_on);
            let (count, is_plain) = write_strokes(&mut job, 0, ru, is_on);
            assert!(is_plain);
            let expected = if was_on {
                "ПРИВЕТХ"
            } else {
                "приветх"
            };
            assert!(text(&job.strokes[..count], ru, is_on) == expected);
            let shifted = job.strokes[..count].iter().filter(|it| it.shift).count();
            assert!(shifted == if was_on == is_on { 0 } else { 7 });
        }
    }

    #[test]
    fn a_dead_key_of_the_target_ends_the_cycle() {
        let layouts = [us(), us_intl()];
        let table = layouts[1].table().unwrap();
        let mut job = Protected::<Job>::new().unwrap();
        typed(&mut job, &layouts, "a'", 0, false);
        assert!(!write_strokes(&mut job, 2, table, false).1);
        assert!(write_strokes(&mut job, 2, layouts[0].table().unwrap(), false).1);
    }

    #[test]
    fn a_shortcut_of_the_deck_is_noticed() {
        let key = |shift, alt_gr| Stroke {
            key: Key::Q,
            shift,
            alt_gr,
        };
        let has =
            |stroke, text: &str| runs_shortcut(&[BACKSPACE, stroke], &[text.parse().unwrap()]);
        assert!(has(key(false, false), "Q") && has(key(true, false), "Shift+Q"));
        assert!(!has(key(false, false), "Ctrl+Q") && !has(key(true, false), "Q"));
        assert!(has(key(false, true), "Alt+Q") && has(key(false, true), "Ctrl+Alt+Q"));
        assert!(has(key(false, false), "Backspace"));
    }

    #[test]
    fn what_was_deleted_and_not_typed_is_left() {
        let layouts = [us(), ru()];
        let ru = layouts[1].table().unwrap();
        for (pressed, left) in [(0, ""), (2, "ет"), (6, "привет"), (8, "ивет"), (12, "")]
        {
            let mut job = Protected::<Job>::new().unwrap();
            typed(&mut job, &layouts, "ghbdtn", 0, false);
            let (count, _) = write_strokes(&mut job, 6, ru, false);
            let mut rest = Protected::<crate::vault::Typed>::new().unwrap();
            unfinished(&job.strokes[..count], 6, pressed, false, &mut rest.rest);
            let strokes: Vec<Stroke> = rest.rest.as_slice().iter().map(Slot::stroke).collect();
            assert!(text(&strokes, ru, false) == left);
        }
    }
}
