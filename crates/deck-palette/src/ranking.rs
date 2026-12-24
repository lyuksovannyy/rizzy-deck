//! Putting the rows of all providers in order.

use crate::item::{Item, Section};
use crate::query::ALIAS_SCORE;
use std::collections::HashMap;

/// How many rows the "Recent" section has at most.
const MAX_RECENT: usize = 8;

/// Orders rows for display.
///
/// Usage adds up to [`MAX_BOOST`](crate::usage::MAX_BOOST) points to a tracked row. The best `limit`
/// rows are kept, and rows of a section are put together, the section with the best row first (see
/// [`Section`]). Rows with a fixed place, such as the fallbacks, neither count nor are cut. A section
/// with a row of at least [`ALIAS_SCORE`], whose alias was typed exactly, is above even an answer.
///
/// With `is_empty`, for an empty query, the most used rows move to a section of their own, and
/// settings and search engines are only shown there.
pub fn rank(
    items: impl IntoIterator<Item = Item>,
    boosts: &HashMap<String, f64>,
    limit: usize,
    is_empty: bool,
) -> Vec<Item> {
    let mut unique: Vec<Item> = Vec::new();
    let mut positions: HashMap<String, usize> = HashMap::new();
    for mut item in items {
        if item.tracked && item.section.placement() == 0 {
            item.score += boosts.get(&item.id).copied().unwrap_or(0.0);
        }
        // Of two rows with one id, such as a suggestion that comes twice, the better one stays.
        match positions.get(&item.id) {
            Some(&at) if unique[at].score >= item.score => {}
            Some(&at) => unique[at] = item,
            None => {
                positions.insert(item.id.clone(), unique.len());
                unique.push(item);
            }
        }
    }
    let better = |a: &Item, b: &Item| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.section.order().cmp(&b.section.order()))
    };
    // Sorting is stable, so rows with equal scores in the end stay as their provider gave them,
    // except for those without any order, which go by name.
    if is_empty {
        unique.sort_by_cached_key(|item| item.title.to_lowercase());
    }
    unique.sort_by(better);

    let (mut top, mut middle, mut bottom) = (Vec::new(), Vec::new(), Vec::new());
    for mut item in unique {
        match item.section.placement() {
            -1 => top.push(item),
            1 => bottom.push(item),
            _ if is_empty && item.score > 0.0 && top.len() < MAX_RECENT => {
                item.section = Section::Recent;
                top.push(item);
            }
            _ if is_empty && matches!(item.section, Section::Settings | Section::Web) => {}
            _ => middle.push(item),
        }
    }
    middle.truncate(limit.saturating_sub(if is_empty { top.len() } else { 0 }));
    top.sort_by_key(|item| item.section.order());

    // The place of a section is that of its best row, which is the first one seen.
    let mut sections: Vec<(Section, Vec<Item>)> = Vec::new();
    for item in middle {
        match sections.iter_mut().find(|(s, _)| *s == item.section) {
            Some((_, rows)) => rows.push(item),
            None => sections.push((item.section.clone(), vec![item])),
        }
    }
    if is_empty {
        sections.sort_by_key(|(section, _)| section.order());
    }
    let aliased = sections.partition_point(|(_, rows)| rows[0].score >= ALIAS_SCORE);
    let middle = sections.split_off(aliased);
    let rows = |sections: Vec<(Section, Vec<Item>)>| sections.into_iter().flat_map(|(_, r)| r);
    let above = rows(sections).chain(top);
    above.chain(rows(middle)).chain(bottom).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item::{Action, ItemAction};

    fn item(id: &str, section: Section, score: f64) -> Item {
        let copy = ItemAction::new("Copy", Action::CopyText(id.into()));
        Item::new(id, id, section, copy).with_score(score)
    }

    fn ids(items: &[Item]) -> Vec<&str> {
        items.iter().map(|item| item.id.as_str()).collect()
    }

    use Section::{Answer, Applications, Commands, Fallback, Settings};

    #[test]
    fn sections_follow_their_best_row() {
        let items = [
            item("fallback", Fallback, 999.0),
            item("c1", Commands, 50.0),
            item("a1", Applications, 90.0),
            item("a2", Applications, 40.0),
            item("c2", Commands, 60.0),
            item("answer", Answer, 0.0),
        ];
        let ranked = rank(items.clone(), &HashMap::new(), 10, false);
        assert_eq!(ids(&ranked), ["answer", "a1", "a2", "c2", "c1", "fallback"]);
        // The limit cuts the worst rows, not the last ones.
        let ranked = rank(items, &HashMap::new(), 3, false);
        assert_eq!(ids(&ranked), ["answer", "a1", "c2", "c1", "fallback"]);
    }

    #[test]
    fn an_exact_alias_is_above_an_answer() {
        let items = [
            item("answer", Answer, 0.0),
            item("url", Section::Url, 100.0),
            item("a1", Applications, 110.0),
            item("c1", Commands, 50.0),
            item("c2", Commands, ALIAS_SCORE),
        ];
        let ranked = rank(items, &HashMap::new(), 10, false);
        // The section stays in one piece.
        assert_eq!(ids(&ranked), ["c2", "c1", "answer", "url", "a1"]);
    }

    #[test]
    fn usage_moves_rows_up_but_not_past_a_much_better_match() {
        let boosts = HashMap::from([("used".to_owned(), 25.0)]);
        let rows = |score| {
            [
                item("exact", Commands, 110.0),
                item("other", Commands, 80.0),
                item("used", Commands, score),
            ]
        };
        let ranked = rank(rows(70.0), &boosts, 10, false);
        assert_eq!(ids(&ranked), ["exact", "used", "other"]);
        let ranked = rank(rows(50.0), &boosts, 10, false);
        assert_eq!(ids(&ranked), ["exact", "other", "used"]);
        let untracked = rows(70.0).map(Item::untracked);
        let ranked = rank(untracked, &boosts, 10, false);
        assert_eq!(ids(&ranked), ["exact", "other", "used"]);
    }

    #[test]
    fn an_empty_query_shows_recent_rows_and_the_rest_by_name() {
        let boosts = HashMap::from([("app b".to_owned(), 10.0), ("set 2".to_owned(), 20.0)]);
        let items = [
            item("set 1", Settings, 0.0),
            item("set 2", Settings, 0.0),
            item("web 1", Section::Web, 0.0),
            item("app b", Applications, 0.0),
            item("app a", Applications, 0.0),
            item("cmd z", Commands, 0.0),
            item("cmd c", Commands, 0.0),
        ];
        let ranked = rank(items, &boosts, 10, true);
        assert_eq!(ids(&ranked), ["set 2", "app b", "cmd c", "cmd z", "app a"]);
        assert_eq!(ranked[1].section, Section::Recent);
    }

    #[test]
    fn duplicates_keep_the_better_score() {
        let items = [
            item("a", Commands, 1.0),
            item("b", Commands, 2.0),
            item("a", Commands, 3.0),
        ];
        let ranked = rank(items, &HashMap::new(), 10, false);
        assert_eq!(ids(&ranked), ["a", "b"]);
        assert_eq!(ranked[0].score, 3.0);
    }
}
