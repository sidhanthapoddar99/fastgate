//! The usual time to a verdict for edits confined to one part of a project.

use crate::numbers::{middle, millis};
use fastgate_analytics::commands::Changed;
use std::collections::BTreeMap;
use std::time::Duration;

/// Milliseconds by part, for parts with at least five measurements. The caller supplies
/// whole, cacheable commands without queue time and maps checkout paths to project parts.
pub fn edit_waits<'a>(
    edits: impl IntoIterator<Item = (Changed, Duration)>,
    part_of: impl Fn(&str) -> Option<&'a str>,
) -> BTreeMap<String, u64> {
    let mut times = BTreeMap::<&str, Vec<Duration>>::new();
    for (changed, time) in edits {
        if changed.names.len() != changed.count as usize {
            continue;
        }
        let mut parts = changed.names.iter().map(|name| part_of(name));
        if let Some(Some(part)) = parts.next()
            && parts.all(|other| other == Some(part))
        {
            times.entry(part).or_default().push(time);
        }
    }
    times
        .into_iter()
        .filter(|(_, times)| times.len() >= 5)
        .filter_map(|(part, times)| Some((part.to_owned(), millis(middle(times)?))))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(names: &[&str], seconds: u64) -> (Changed, Duration) {
        let files = Changed {
            count: names.len() as u32,
            names: names.iter().map(|name| name.to_string()).collect(),
        };
        (files, Duration::from_secs(seconds))
    }

    fn part(path: &str) -> Option<&'static str> {
        match path.split_once('/')?.0 {
            "api" => Some("api"),
            "web" => Some("web"),
            _ => None,
        }
    }

    #[test]
    fn five_edits_give_the_middle_wait_in_milliseconds() {
        let edits = [5, 1, 20, 4, 2].map(|s| edit(&["api/a.rs", "api/b.rs"], s));
        assert_eq!(
            edit_waits(edits, part),
            BTreeMap::from([("api".into(), 4000)])
        );
    }

    #[test]
    fn a_mixed_or_incomplete_edit_cannot_make_a_fifth_for_either_part() {
        let mut edits = vec![edit(&["api/a.rs"], 1); 4];
        edits.extend(vec![edit(&["web/b.js"], 2); 4]);
        assert!(edit_waits(edits.clone(), part).is_empty());
        let mut cut = edit(&["web/b.js"], 3);
        cut.0.count = 2;
        edits.push(cut);
        edits.push(edit(&["api/a.rs", "web/b.js"], 4));
        edits.push(edit(&["api/a.rs", "outside"], 5));
        assert!(edit_waits(edits, part).is_empty());
    }
}
