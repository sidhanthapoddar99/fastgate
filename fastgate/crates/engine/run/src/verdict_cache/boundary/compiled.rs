//! The files a target's build read that no line of the config leads to. Their target is selected
//! for an edit to one from the project's list, and a warning names the line that needs no list.

use crate::language::Languages;
use crate::process::redact::Redactor;
use crate::verdict_cache::{Run, settings::Place};
use fastgate_diag::{Diagnostic, codes::config::COMPILED_READ};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::select::{Changes, SelectionKind, select};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The most files the warning of a run names.
const SHOWN: usize = 5;

impl Run<'_> {
    /// Adds `named`, what a build of `target` read by name and its key leaves out, to the project's
    /// list, and warns once of what is new there.
    pub(in crate::verdict_cache) fn list_compiled(
        &mut self,
        target: &str,
        named: &BTreeSet<PathBuf>,
    ) {
        // The build's paths have their links resolved, and a checkout can be opened through one.
        let top = &self.place.repo.top;
        let real = fastgate_base::path::canonical(top).unwrap_or_else(|_| top.clone());
        let read: BTreeSet<String> = named
            .iter()
            .filter_map(|path| fastgate_base::path::slashes(path.strip_prefix(&real).ok()?))
            .filter(|path| !path.is_empty())
            .collect();
        if read.is_empty() {
            return;
        }
        let new = self.store.keep_compiled(target, &read);
        let prefix = self.place.repo.prefix.clone();
        let known = (self.loaded, self.languages);
        let shown = warning(known, (target, &new), &prefix, self.redactor(), SHOWN);
        self.wrong.extend(shown);
    }
}

/// What to say of the files `read`, named from the checkout's top, that a build of `target` read:
/// nothing of one that an edit already leads from to `target`, or that is gone. `prefix` is the
/// project's folder below the top.
pub fn warning(
    (loaded, languages): (&Loaded, &Languages<'_>),
    (target, read): (&str, &[String]),
    prefix: &str,
    redactor: &Redactor,
    most: usize,
) -> Option<Diagnostic> {
    // Changes never select a target that runs by name alone, so there is nothing to miss.
    let targets = &loaded.config.model.targets;
    let mut names = loaded.config.run_as(target);
    if names.all(|name| {
        targets
            .get(name)
            .is_none_or(|t| t.selection == SelectionKind::OptIn)
    }) {
        return None;
    }
    let own = |path: &'_ String| path.strip_prefix(prefix).map(str::to_owned);
    let settings = Place::of(languages, (loaded, prefix), target);
    let paths: Vec<String> = read
        .iter()
        .filter(|path| !settings.iter().any(|place| place.takes(path)))
        .filter_map(own)
        .filter(|path| loaded.root.join(path).exists() && !leads(loaded, target, path))
        .filter_map(|path| redactor.visible_ignored(Path::new(&path)))
        .map(|path| match loaded.root.join(&path).is_dir() {
            true => format!("{path}/**"),
            false => path,
        })
        .collect();
    let list = |paths: &[String]| {
        let quoted: Vec<_> = paths.iter().map(|path| format!("{path:?}")).collect();
        quoted.join(", ")
    };
    if paths.is_empty() {
        return None;
    }
    let more = match paths.len().saturating_sub(most) {
        0 => String::new(),
        more => format!(" and {more} more, which `fastgate check` names"),
    };
    let shown = &paths[..paths.len().min(most)];
    let file = loaded.spot(target).file;
    let file = file.display();
    Some(Diagnostic::warning(
        &COMPILED_READ,
        format!(
            "the build of `{target}` reads files that its boundary and `reads` leave out: \
             {}{more}. An edit to one selects `{target}` only where fastgate has seen such a \
             build. For every machine, add them to `reads` of `{target}` in {file}, or a boundary \
             that holds them to `uses`",
            list(shown)
        ),
    ))
}

/// Whether the config alone leads from an edit of `path` to `target`.
fn leads(loaded: &Loaded, target: &str, path: &str) -> bool {
    let path = match loaded.root.join(path).is_dir() {
        true => format!("{path}/any"),
        false => path.to_owned(),
    };
    let changes = Changes {
        paths: vec![path],
        ..Changes::default()
    };
    select(&loaded.compiled, &changes).is_ok_and(|plan| {
        let mut names = loaded.config.run_as(target);
        names.any(|name| plan.reached.contains_key(name))
    })
}
