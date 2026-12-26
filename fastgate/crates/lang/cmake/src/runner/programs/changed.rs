//! Why tests keep no pass: which part of each key changed, while they ran or since the last run,
//! and which files of their working folders, so a person can find what writes there.

use fastgate_reuse::program::{Facts, Files};
use std::collections::BTreeMap;

/// The most files a line names, and the most folders that have a line, before the rest is a count.
const SHOWN: usize = 8;

/// The words of a line for the tests and of one for a folder: `{}` is what the line counts or
/// names.
pub(super) type Words = [&'static str; 2];
/// After a run, for the tests that passed in it.
pub(super) const MEANWHILE: Words = [
    "kept no pass of {} test(s) whose key changed while they ran",
    "{} changed while the tests ran",
];
/// Before a run, for the tests that it starts.
pub(super) const SINCE: Words = [
    "{} test(s) run again, because their key changed since the last run",
    "{} changed since the last run",
];
/// The same in a new build folder, such as that of a new worktree.
pub(super) const ELSEWHERE: Words = [
    "{} test(s) run, because their key differs from the last run in another build folder",
    "{} differs from the last run in another build folder",
];

/// The log lines for tests whose key differs: how many, by the parts that changed, then each
/// working folder that changed, with its files. None when no key changed.
pub(super) fn lines<'a>(
    [tests, folder]: Words,
    pairs: impl Iterator<Item = (&'a Facts, &'a Facts)>,
    before: &BTreeMap<String, Files>,
    after: &BTreeMap<String, Files>,
) -> Vec<String> {
    let Some((count, parts)) = counted(pairs) else {
        return Vec::new();
    };
    let tests = tests.replace("{}", &count.to_string());
    let mut lines = vec![format!("{tests}: {parts}")];
    let changed: Vec<_> = after
        .iter()
        .filter_map(|(name, files)| Some((name, files, before.get(name)?)))
        .filter(|(_, files, old)| files != old)
        .collect();
    for (name, files, old) in changed.iter().take(SHOWN) {
        let files = shown(&files.changed_from(old));
        lines.push(format!("{}: {files}", folder.replace("{}", name)));
    }
    if changed.len() > SHOWN {
        let more = format!("{} more working folders", changed.len() - SHOWN);
        lines.push(folder.replace("{}", &more));
    }
    lines
}

/// How many of the keys differ, and by which parts. None when no key does.
fn counted<'a>(pairs: impl Iterator<Item = (&'a Facts, &'a Facts)>) -> Option<(usize, String)> {
    let mut parts = BTreeMap::<&str, usize>::new();
    let mut count = 0;
    for (old, new) in pairs {
        let changed = new.changed_from(old);
        count += usize::from(!changed.is_empty());
        for part in changed {
            *parts.entry(part).or_default() += 1;
        }
    }
    let parts: Vec<String> = parts
        .iter()
        .map(|(part, n)| format!("{part} ({n})"))
        .collect();
    (count > 0).then(|| (count, parts.join(", ")))
}

fn shown(files: &[String]) -> String {
    let mut text = files[..files.len().min(SHOWN)].join(", ");
    if files.len() > SHOWN {
        text.push_str(&format!(" and {} more", files.len() - SHOWN));
    }
    text
}
