//! Which folders of the search path are others than at an earlier decision.

use serde::{Deserialize, Serialize};

/// The most folders of one kind that a sentence names.
const NAMED: usize = 3;

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct ChangedFolders {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<String>,
    /// Those that now stand before or behind another one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub moved: Vec<String>,
}

impl ChangedFolders {
    pub(super) fn between(was: &[String], now: &[String]) -> Self {
        type Two = (Vec<String>, Vec<String>);
        let without = |all: &[String], other: &[String]| -> Two {
            all.iter().cloned().partition(|one| other.contains(one))
        };
        let (was, removed) = without(was, now);
        let (now, added) = without(now, &was);
        Self {
            added,
            removed,
            moved: moved(was, now),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.moved.is_empty()
    }

    /// Such as `in PATH added /a and removed /b`, or `None` when no folder is known.
    pub fn words(&self) -> Option<String> {
        let kinds = [
            ("added", &self.added),
            ("removed", &self.removed),
            ("moved", &self.moved),
        ];
        let said = kinds
            .iter()
            .filter(|(_, folders)| !folders.is_empty())
            .map(|(what, folders)| format!("{what} {}", list(folders)));
        let said: Vec<_> = said.collect();
        (!said.is_empty()).then(|| format!("in PATH {}", said.join(", ")))
    }

    /// Without those that a log would mask.
    pub fn redact(&mut self, sensitive: impl Fn(&str) -> bool) {
        for folders in [&mut self.added, &mut self.removed, &mut self.moved] {
            folders.retain(|folder| !sensitive(folder));
        }
    }
}

/// The fewest steps from one order to the other, as a person would say it: of the two folders that
/// differ first, the one that went further is the one that moved. Both lists hold the same folders.
fn moved(mut was: Vec<String>, mut now: Vec<String>) -> Vec<String> {
    let mut moved = Vec::new();
    while let Some(at) = was.iter().zip(&now).position(|(one, other)| one != other) {
        let place = |all: &[String], folder| all.iter().position(|one| one == folder);
        let later = place(&now, &was[at]);
        let earlier = place(&was, &now[at]);
        let folder = match later > earlier {
            true => was[at].clone(),
            false => now[at].clone(),
        };
        was.retain(|one| *one != folder);
        now.retain(|one| *one != folder);
        moved.push(folder);
    }
    moved
}

/// Control characters stay escaped. A Windows path keeps its single backslashes.
fn list(folders: &[String]) -> String {
    let shown = |one: &String| format!("`{}`", one.escape_debug().to_string().replace(r"\\", r"\"));
    let named: Vec<_> = folders.iter().take(NAMED).map(shown).collect();
    match folders.len() - named.len() {
        0 => named.join(" and "),
        more => format!("{} and {more} more", named.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::ChangedFolders;

    fn words(was: &str, now: &str) -> Option<String> {
        let folders = |text: &str| -> Vec<String> { text.split(' ').map(str::to_owned).collect() };
        ChangedFolders::between(&folders(was), &folders(now)).words()
    }

    #[test]
    fn a_reason_names_what_is_new_what_is_gone_and_the_one_folder_that_moved() {
        let said = |was, now, want: &str| assert_eq!(words(was, now).as_deref(), Some(want));
        said("/a /b", "/x /a /b", "in PATH added `/x`");
        said("/a /b", "/a", "in PATH removed `/b`");
        said("/a /b /c /d", "/d /a /b /c", "in PATH moved `/d`");
        said("/a /b /c /d", "/b /c /d /a", "in PATH moved `/a`");
        said(
            "/a /b /c",
            "/x /c /a",
            "in PATH added `/x`, removed `/b`, moved `/c`",
        );
        said("/a", "/a /1 /2", "in PATH added `/1` and `/2`");
        said(
            "/a",
            "/a /1 /2 /3 /4",
            "in PATH added `/1`, `/2`, `/3` and 1 more",
        );
        assert_eq!(words("/a /b", "/a /b"), None);
    }

    #[test]
    fn a_folder_that_a_log_would_mask_is_not_named() {
        let folders = |one: &str| vec!["/a".to_owned(), one.to_owned()];
        let mut changed = ChangedFolders::between(&folders("/token"), &folders("/b"));
        changed.redact(|name| name.contains("token"));
        assert_eq!(changed.words().as_deref(), Some("in PATH added `/b`"));
    }
}
