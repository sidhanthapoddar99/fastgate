//! The marks of the answers in which a version manager named the program that fastgate had told from
//! the manager's own folders. A mark is a digest of all that the two rested on, so while it is the
//! same, asking the manager again tells nothing new. It holds no answer, and a lost one only has the
//! manager asked again.

use super::{MAX_AGE, Results, read, write_ordinary};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::SystemTime;

/// The most marks one checkout keeps. Past it only those of the latest look stay, so facts that
/// moved on cannot grow the set without end.
const MOST: usize = 1_000;

/// Each mark with the Unix second in which the manager was asked. It counts for a month from then
/// on, however often it is used.
pub type Agreed = BTreeMap<String, i64>;

impl Results {
    pub fn agreed(&self, root: &Path) -> Agreed {
        let kept = read::<Agreed>(&self.memo_path(root, NAME)).hint();
        kept.map(|kept| in_time(kept, now())).unwrap_or_default()
    }

    /// Adds `seen`, the marks of the latest look. Runs that write at once can lose some of them.
    pub fn keep_agreed(&self, root: &Path, seen: Agreed) {
        let mut kept = self.agreed(root);
        if seen.keys().all(|mark| kept.contains_key(mark)) {
            return;
        }
        kept.extend(seen.clone());
        if kept.len() > MOST {
            kept = seen;
        }
        if let Ok(bytes) = serde_json::to_vec(&kept) {
            let _ = write_ordinary(&self.memo_path(root, NAME), &bytes);
        }
    }
}

const NAME: &str = "agreed answers v1";

fn now() -> i64 {
    fastgate_base::time::unix(SystemTime::now()).map_or(0, |(seconds, _)| seconds)
}

/// Those of `kept` that were asked for in the last month. One from the future says that the clock
/// moved, so nobody knows its age.
fn in_time(mut kept: Agreed, now: i64) -> Agreed {
    let most = MAX_AGE.as_secs() as i64;
    kept.retain(|_, asked| (0..=most).contains(&now.saturating_sub(*asked)));
    kept
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ordinary::tests::Fixture;

    fn marks(names: impl IntoIterator<Item = usize>, asked: i64) -> Agreed {
        let named = names
            .into_iter()
            .map(|name| (format!("mark-{name}"), asked));
        named.collect()
    }

    #[test]
    fn marks_add_up_until_there_are_too_many() {
        let Fixture { store, root, .. } = &Fixture::new();
        let (root, asked) = (root.path(), now());
        assert_eq!(store.agreed(root), Agreed::new());
        store.keep_agreed(root, marks(0..2, asked));
        store.keep_agreed(root, marks(1..3, asked));
        assert_eq!(store.agreed(root), marks(0..3, asked));
        assert_eq!(store.agreed(&root.join("other")), Agreed::new());

        store.keep_agreed(root, marks(3..MOST, asked));
        assert_eq!(store.agreed(root).len(), MOST);
        store.keep_agreed(root, marks([0, MOST], asked));
        assert_eq!(store.agreed(root), marks([0, MOST], asked));
    }

    #[test]
    fn a_mark_counts_for_a_month_from_its_question_and_never_from_the_future() {
        let (now, month) = (now(), 30 * 86_400);
        let nearly = now - month + 60;
        for (asked, counts) in [
            (nearly, true),
            (now - month - 60, false),
            (now + 600, false),
        ] {
            let Fixture { store, root, .. } = &Fixture::new();
            store.keep_agreed(root.path(), marks([0], asked));
            let kept = store.agreed(root.path());
            assert_eq!(kept.len(), usize::from(counts), "{asked}");
        }
        let Fixture { store, root, .. } = &Fixture::new();
        store.keep_agreed(root.path(), marks([0], nearly));
        store.keep_agreed(root.path(), marks([0], now));
        let kept = store.agreed(root.path());
        assert_eq!(kept, marks([0], nearly), "its use renews nothing");
    }

    #[test]
    fn a_damaged_list_holds_no_mark() {
        let Fixture { store, root, .. } = &Fixture::new();
        let root = root.path();
        store.keep_agreed(root, marks([0], now()));
        std::fs::write(store.memo_path(root, NAME), b"{}").unwrap();
        assert_eq!(store.agreed(root), Agreed::new());
        store.keep_agreed(root, marks([1], now()));
        assert_eq!(store.agreed(root).len(), 1);
    }
}
