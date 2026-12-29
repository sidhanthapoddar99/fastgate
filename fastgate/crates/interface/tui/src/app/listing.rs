//! Which rows of a page are listed, and in what order: find and sort, written once for every
//! page.

use crate::pages::{Item, Sort, Val};
use std::cmp::Ordering;

/// Whether the text of a row is one that `find` looks for: it has every word.
pub(crate) fn finds(find: &str) -> impl Fn(&str) -> bool {
    let find = find.to_lowercase();
    let words: Vec<String> = find.split_whitespace().map(str::to_owned).collect();
    move |text| words.iter().all(|w| text.contains(w))
}

/// The places in `items` to list. `sort` names the value to order by and whether the largest
/// stands first. Both stay inside a group.
pub(crate) fn listed(items: &[Item], sort: Option<(usize, &Sort)>, find: &str) -> Vec<usize> {
    let found = finds(find);
    let mut rows: Vec<usize> = (0..items.len())
        .filter(|i| found(&items[*i].find))
        .collect();
    if let Some((by, sort)) = sort {
        rows.sort_by(|a, b| {
            let (a, b) = (&items[*a], &items[*b]);
            a.group
                .cmp(&b.group)
                .then_with(|| b.key.is_all().cmp(&a.key.is_all()))
                .then_with(|| compare(a.vals.get(by), b.vals.get(by), sort.largest_first))
                // Equal values keep the order of what they are, so rows do not swap by themselves.
                .then_with(|| a.key.cmp(&b.key))
        });
    }
    rows
}

/// What is missing stands last in both directions.
fn compare(a: Option<&Val>, b: Option<&Val>, largest_first: bool) -> Ordering {
    let known = |v: Option<&Val>| !matches!(v, None | Some(Val::Missing));
    match (known(a), known(b)) {
        (false, false) => Ordering::Equal,
        (false, true) => Ordering::Greater,
        (true, false) => Ordering::Less,
        (true, true) if largest_first => b.cmp(&a),
        (true, true) => a.cmp(&b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::RowKey;

    fn item(name: &str, group: usize, val: Val) -> Item {
        Item {
            key: RowKey(format!("run:{name}")),
            group,
            find: format!("{name} harbor failed"),
            vals: vec![val],
        }
    }

    fn items() -> Vec<Item> {
        vec![
            item("b", 0, Val::Num(5)),
            item("a", 0, Val::Num(5)),
            item("c", 0, Val::Missing),
            item("d", 0, Val::Num(0)),
            item("everything else", 1, Val::Num(99)),
        ]
    }

    fn names(rows: &[usize]) -> Vec<String> {
        rows.iter()
            .map(|i| items()[*i].key.0[4..].to_owned())
            .collect()
    }

    const DOWN: Sort = Sort {
        head: "GB",
        largest_first: true,
    };
    const UP: Sort = Sort {
        head: "GB",
        largest_first: false,
    };

    #[test]
    fn what_is_unknown_stands_last_both_ways_and_a_group_keeps_its_place() {
        let by = |sort| names(&listed(&items(), Some((0, sort)), ""));
        assert_eq!(by(&DOWN), ["a", "b", "d", "c", "everything else"]);
        assert_eq!(by(&UP), ["d", "a", "b", "c", "everything else"]);
    }
}
