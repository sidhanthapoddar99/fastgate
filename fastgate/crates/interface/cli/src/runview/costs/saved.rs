//! The uncommitted files of a checkout and when each was saved, looked up beside the command, which
//! never waits for it.

use fastgate_workspace::git::{Differs, Repo};
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::UNIX_EPOCH;

/// The answer, once it is there.
#[derive(Debug, Clone, Default)]
pub(crate) struct LastSave(Arc<OnceLock<Uncommitted>>);

/// The files of a checkout that differ from its commit, those that Git ignores left out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Uncommitted {
    /// `None` when nobody knows, which is not none.
    pub files: Option<u32>,
    /// When the newest was saved, in milliseconds since the Unix epoch. `None` when nobody knows,
    /// or only deleted files are among them.
    pub saved_ms: Option<i64>,
    /// Those that Git tracks.
    pub tracked: Option<Saved>,
}

/// Tracked files that differ from the commit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Saved {
    /// When each was saved, in milliseconds since the Unix epoch, and its place in the checkout,
    /// the newest first. A deleted one has the time of the folder that it left.
    files: Vec<(i64, String)>,
}

/// The most files that a run names. More than so many come from another branch or a rewrite, and
/// their number says as much.
const MOST_NAMED: usize = 30;

impl Saved {
    /// What was saved after `since`, which is when the checkout's last kept command started: that
    /// one read the older ones already. `None`: the checkout has no such command.
    pub(crate) fn after(&self, since: Option<i64>) -> fastgate_analytics::commands::Changed {
        let new = |(at, _): &&(i64, String)| since.is_none_or(|since| *at >= since);
        let names = self.files.iter().take_while(new).map(|(_, name)| name);
        fastgate_analytics::commands::Changed {
            count: u32::try_from(names.clone().count()).unwrap_or(u32::MAX),
            names: names.take(MOST_NAMED).cloned().collect(),
        }
    }
}

impl LastSave {
    /// Starts to look in a checkout. The caller starts git itself, so a report always counts it.
    pub(crate) fn look(repo: Option<&Repo>) -> Self {
        let found = Self::default();
        if let Some((top, listing)) =
            repo.and_then(|repo| Some((repo.top.clone(), repo.uncommitted().ok()?)))
        {
            let answer = found.clone();
            std::thread::spawn(move || {
                if let Some(files) = listing.files() {
                    let _ = answer.0.set(seen(&top, &files));
                }
            });
        }
        found
    }

    /// What is known by now.
    pub(super) fn known(&self) -> Uncommitted {
        self.0.get().cloned().unwrap_or_default()
    }
}

fn seen(top: &Path, files: &[Differs]) -> Uncommitted {
    let mut newest = None;
    let mut tracked = Vec::new();
    for file in files {
        let saved = saved(&file.path);
        // A deleted file has no time any more, so it does not count.
        newest = newest.max(saved);
        if file.tracked {
            let left = || file.path.ancestors().skip(1).find_map(self::saved);
            let at = saved.or_else(left).unwrap_or(i64::MAX);
            let name = file.path.strip_prefix(top).unwrap_or(&file.path);
            tracked.push((at, name.to_string_lossy().into_owned()));
        }
    }
    tracked.sort_unstable_by(|(a, one), (b, other)| b.cmp(a).then_with(|| one.cmp(other)));
    Uncommitted {
        files: u32::try_from(files.len()).ok(),
        saved_ms: newest,
        tracked: Some(Saved { files: tracked }),
    }
}

fn saved(path: &Path) -> Option<i64> {
    let at = std::fs::symlink_metadata(path).ok()?.modified().ok()?;
    i64::try_from(at.duration_since(UNIX_EPOCH).ok()?.as_millis()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_names_the_tracked_files_saved_since_the_last_one() {
        let dir = tempfile::tempdir().expect("temp");
        let at = |ms: u64| UNIX_EPOCH + std::time::Duration::from_millis(ms);
        let save = |name: &str, ms| {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().expect("a folder")).expect("folder");
            let file = std::fs::File::create(path).expect("file");
            file.set_modified(at(ms)).expect("time");
        };
        save("old.rs", 100);
        save("src/new.rs", 300);
        save("own.txt", 900);
        save("gone/left.rs", 1);
        let gone = std::fs::File::open(dir.path().join("gone")).expect("folder");
        gone.set_modified(at(200)).expect("time");
        let differs = |name: &str, tracked| Differs {
            path: dir.path().join(name),
            tracked,
        };
        let files = [
            differs("old.rs", true),
            differs("src/new.rs", true),
            differs("own.txt", false),
            differs("gone/file.rs", true),
        ];
        let seen = seen(dir.path(), &files);
        assert_eq!((seen.files, seen.saved_ms), (Some(4), Some(900)));
        let tracked = seen.tracked.expect("listed");
        let after = |since| tracked.after(since);
        assert_eq!(after(Some(150)).names, ["src/new.rs", "gone/file.rs"]);
        assert_eq!(after(Some(301)).count, 0, "known to be none");
        assert_eq!(after(None).count, 3, "every one, before a first run");

        let many: Vec<_> = (0..100).map(|n| (n, format!("f{n}"))).rev().collect();
        let many = Saved { files: many }.after(None);
        assert_eq!((many.count, many.names.len()), (100, MOST_NAMED));
        assert_eq!(many.names[0], "f99");
    }
}
