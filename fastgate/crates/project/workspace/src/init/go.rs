//! Go: each module that has a test file.

use super::links::Project;
use super::tree::{folder, within};
use super::{Scan, Suite};
use crate::config::form::keys::words::Language;
use crate::config::keys::target::Runner;

pub(super) fn find(scan: &mut Scan<'_>) {
    let modules = scan.tree.named("go.mod");
    for &file in &modules {
        let read = scan.tree.read(file);
        let Some(text) = scan.kept(file, read) else {
            continue;
        };
        let at = folder(file);
        scan.projects.push(project(at, &text));
        let nested = |file: &str| {
            let mut inner = modules.iter().map(|module| folder(module));
            inner.any(|inner| inner != at && within(inner, at) && within(file, inner))
        };
        // Go skips a folder or a file whose name starts with `_` or `.`.
        let seen = |file: &str| {
            !file[at.len()..]
                .split('/')
                .any(|part| part.starts_with(['_', '.']))
        };
        let test = |file: &&str| file.ends_with("_test.go") && !nested(file) && seen(file);
        if scan.tree.under(at).any(|file| test(&file)) {
            scan.suite(Language::Go, file, Runner::Go, Suite::default());
        }
    }
}

/// Every word of the file counts as a name it needs. A module of this repository that is only
/// mentioned then reaches one target too many, which costs a run and hides nothing.
fn project(at: &str, text: &str) -> Project {
    let words = || text.split_whitespace().map(str::to_owned);
    let name = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("module "));
    Project {
        family: "go",
        at: at.to_owned(),
        name: name
            .and_then(|name| name.split_whitespace().next())
            .map(str::to_owned),
        names: words().collect(),
        paths: words().filter(|word| word.starts_with('.')).collect(),
    }
}
