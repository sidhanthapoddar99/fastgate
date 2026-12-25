//! Which test files a group hands to its test tool.

use super::At;
use crate::config::form::facts::{Facts, Globs};
use crate::config::form::keys::words::Text;
use crate::config::form::lower::out::placed;
use crate::config::keys::target::Runner;
use crate::init::tree::{name, within};

/// What the tool gets, from its working folder. Empty for all that it finds there.
pub(crate) enum Files {
    /// There is no test file.
    None,
    Whole,
    Named(Vec<Text>),
}

pub(crate) fn of(facts: &Facts<'_>, at: &At<'_>, runner: Runner) -> Files {
    let group = &at.group.value;
    let own = !group.files.is_empty();
    let written = if own {
        &group.files
    } else {
        &at.lane.boundary().paths
    };
    let globs = Globs::new(written.iter().map(|glob| glob.value.as_str()));
    let cwd = group.root.as_ref().unwrap_or(at.root).value.as_str();
    let is_test = |path: &str| {
        let whole = |glob: &Text| glob.value == path;
        within(path, &at.root.value)
            && at.lane.globs.holds(path)
            && (is_test(runner, path) || (own && written.iter().any(whole)))
            && holds(&globs, written, path)
    };
    let place = written.first().map_or_else(|| at.place(), |first| placed(first, ()));
    // A list of folders stays a list of folders, so a new file in one of them changes no command.
    if let Some(folders) = folders(written)
        && folders.iter().all(|folder| within(&folder.value, cwd) || within(cwd, &folder.value))
    {
        let tested = |folder: &&Text| facts.any_file(&folder.value, &is_test);
        let folders: Vec<&Text> = folders.iter().filter(tested).collect();
        if folders.is_empty() {
            return Files::None;
        }
        if folders.iter().any(|folder| within(cwd, &folder.value)) {
            return Files::Whole;
        }
        let named = folders.iter().filter_map(|folder| {
            let inner = below(&folder.value, cwd)?;
            Some(placed(folder, inner.to_owned()))
        });
        return Files::Named(named.collect());
    }
    let mut files = Vec::new();
    for base in &globs.bases {
        facts.each_file(base, &mut |path| {
            if is_test(path) {
                files.push(path.to_owned());
            }
        });
    }
    files.sort_unstable();
    files.dedup();
    let files: Vec<Text> = files
        .iter()
        .filter_map(|path| Some(placed(&place, below(path, cwd)?.to_owned())))
        .collect();
    match files.is_empty() {
        true => Files::None,
        false => Files::Named(files),
    }
}

/// A folder in the list means every file below it.
fn holds(globs: &Globs, written: &[Text], path: &str) -> bool {
    let folder = |glob: &Text| {
        let plain = glob.value.trim_end_matches('/');
        !plain.starts_with('!') && within(path, plain)
    };
    globs.holds(path) || written.iter().any(folder)
}

/// The list as plain folders, when it says nothing else.
fn folders(written: &[Text]) -> Option<Vec<Text>> {
    let plain = |glob: &Text| {
        let folder = glob.value.strip_suffix("/**").unwrap_or(&glob.value);
        let folder = folder.trim_end_matches('/');
        let folder = if folder == "**" { "" } else { folder };
        let is_plain = !folder.contains(['*', '?', '[', '{', '!']);
        is_plain.then(|| placed(glob, folder.to_owned()))
    };
    written.iter().map(plain).collect()
}

/// `path` as seen from `folder`.
fn below<'p>(path: &'p str, folder: &str) -> Option<&'p str> {
    if folder.is_empty() {
        return Some(path);
    }
    path.strip_prefix(folder)?.strip_prefix('/')
}

/// Whether a test tool takes the file for a test by its name.
fn is_test(runner: Runner, path: &str) -> bool {
    let Some((stem, end)) = name(path).rsplit_once('.') else {
        return false;
    };
    if runner == Runner::Pytest {
        return end == "py" && (stem.starts_with("test_") || stem.ends_with("_test"));
    }
    let script = matches!(end, "ts" | "tsx" | "js" | "jsx" | "mts" | "cts" | "mjs" | "cjs");
    let marked = [".test", ".spec"].iter().any(|mark| stem.ends_with(mark));
    let bun = runner == Runner::Bun && ["_test", "_spec"].iter().any(|mark| stem.ends_with(mark));
    let jest = runner == Runner::Jest && path.split('/').any(|part| part == "__tests__");
    script && (marked || bun || jest)
}
