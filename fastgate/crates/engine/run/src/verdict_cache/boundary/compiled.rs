//! The files a target's build read that no line of the config leads to. Their target is selected
//! for an edit to one from the project's list, and a warning names the line that needs no list.

use crate::process::redact::Redactor;
use crate::session::TargetReport;
use crate::verdict_cache::Run;
use fastgate_cache::input::InputStamp;
use fastgate_diag::{Diagnostic, codes::config::COMPILED_READ};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::select::{Changes, select};
use std::collections::BTreeSet;
use std::path::Path;

/// The most files the warning of a run names.
const SHOWN: usize = 5;

impl Run<'_> {
    /// Adds the files `stamps` hold, which the key of `target` leaves out, to the project's list,
    /// and warns once of those that are new there.
    pub(in crate::verdict_cache) fn list_compiled(
        &mut self,
        target: &TargetReport,
        stamps: &[InputStamp],
    ) {
        let Some(inputs) = target.compiled_inputs.as_ref() else {
            return;
        };
        let top = &self.place.repo.top;
        let named = stamps
            .iter()
            .map(|stamp| stamp.path_from(&self.loaded.root));
        let read: BTreeSet<String> = named
            .filter(|path| !inputs.by_default.contains(path))
            .filter_map(|path| fastgate_base::path::slashes(path.strip_prefix(top).ok()?))
            .collect();
        if read.is_empty() {
            return;
        }
        let new = self.store.keep_compiled(&target.name, &read);
        let prefix = self.place.repo.prefix.clone();
        let shown = warning(
            self.loaded,
            (&target.name, &new),
            &prefix,
            self.redactor(),
            SHOWN,
        );
        self.wrong.extend(shown);
    }
}

/// What to say of the files `read`, named from the checkout's top, that a build of `target` read:
/// nothing of one that an edit already leads from to `target`, or that is gone. `prefix` is the
/// project's folder below the top.
pub fn warning(
    loaded: &Loaded,
    (target, read): (&str, &[String]),
    prefix: &str,
    redactor: &Redactor,
    most: usize,
) -> Option<Diagnostic> {
    let own = |path: &'_ String| path.strip_prefix(prefix).map(str::to_owned);
    let paths: Vec<String> = read
        .iter()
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
    Some(Diagnostic::warning(
        &COMPILED_READ,
        format!(
            "the build of `{target}` reads files that its boundary and `reads` leave out: \
             {}{more}. An edit to one selects `{target}` only where fastgate has seen such a \
             build. For every machine, add them to `reads` of [target.{target}], or a boundary \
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
        let covered = plan.covered.iter().map(|covered| &covered.target);
        plan.run.iter().chain(covered).any(|t| t.name == target)
    })
}
