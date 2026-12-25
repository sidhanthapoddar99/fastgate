//! Explain a surprising scope once, before workers divide the selected targets. Inspect the
//! names in Git's index and the config without descending into ignored folders.

pub(crate) mod unowned;

use crate::frame::spec::Failure;
use fastgate_diag::{Code, Diagnostic, codes::config as code};
use fastgate_run::verdict_cache::Look;
use fastgate_workspace::boundary::{
    Filter, Owners, Tracking, default_ignored, default_ignored_as, is_code, is_document,
};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::git::{Repo, in_a_checkout};
use std::borrow::Borrow;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub(crate) fn of<'a>(loaded: &'a Loaded, name: &str) -> Option<&'a str> {
    Some(
        loaded
            .project
            .target
            .get(name)?
            .value
            .boundary
            .as_ref()?
            .value
            .as_str(),
    )
}

/// `tracked` are the files that Git tracks, for a caller that knows them. `repo` is asked for the
/// others, which it takes from the one listing of this process.
pub(crate) fn warnings<R: Borrow<Repo>>(
    loaded: &Loaded,
    targets: &[String],
    tracked: Option<&[String]>,
    repo: impl FnOnce() -> fastgate_diag::Result<R>,
) -> Result<Vec<Diagnostic>, Failure> {
    warnings_with_look(loaded, targets, tracked, repo, None, false)
}

/// As [`warnings`], reusing an existing checkout look when the caller already built one.
/// When `skip_unowned` is true, the caller runs `unowned::fault_with_look` itself and replaces any
/// `UNOWNED_CODE` warning, so this pass skips the duplicate `no_settings` walk.
pub(crate) fn warnings_with_look<R: Borrow<Repo>>(
    loaded: &Loaded,
    targets: &[String],
    tracked: Option<&[String]>,
    repo: impl FnOnce() -> fastgate_diag::Result<R>,
    look: Option<&Look>,
    skip_unowned: bool,
) -> Result<Vec<Diagnostic>, Failure> {
    let project = &loaded.project;
    let flags = project.warnings;
    let includes = flags.force_include
        && (!project.include.is_empty()
            || project
                .boundary
                .values()
                .any(|b| !b.value.include.is_empty()));
    let check_unowned = flags.unowned_code && !skip_unowned;
    let files = check_unowned || flags.tracked_ignored || includes;
    if !files && !flags.project_dir_check {
        return Ok(Vec::new());
    }
    let owners = Owners::new(project).map_err(invalid)?;
    let mut notes = Vec::new();
    if flags.project_dir_check {
        notes.extend(directory(loaded, targets, &owners)?);
    }
    let ask = tracked.is_none() || check_unowned;
    if files && (!ask || in_a_checkout(&loaded.root)) {
        let (listed, new) = match ask.then(repo).transpose()? {
            Some(repo) => list(repo.borrow(), tracked.is_none(), check_unowned)?,
            None => Default::default(),
        };
        let names = (tracked.unwrap_or(&listed), &new[..]);
        notes.extend(inventory(
            loaded,
            names,
            &owners,
            (includes, check_unowned),
            look,
        )?);
    }
    Ok(notes)
}

/// The files that Git tracks and those that are new, each where it is asked for.
fn list(
    repo: &Repo,
    tracked: bool,
    new: bool,
) -> fastgate_diag::Result<(Vec<String>, Vec<String>)> {
    let tracked = tracked.then(|| repo.first_tracked()).transpose()?;
    let new = new.then(|| repo.first_new()).transpose()?;
    Ok((tracked.unwrap_or_default(), new.unwrap_or_default()))
}

fn invalid(why: impl ToString) -> Failure {
    Diagnostic::error(&code::BOUNDARY_BAD, why.to_string()).into()
}

fn directory(
    loaded: &Loaded,
    targets: &[String],
    owners: &Owners,
) -> Result<Option<Diagnostic>, Failure> {
    let flags = &loaded.project.warnings;
    let cwd = std::env::current_dir().map_err(invalid)?;
    let root = fastgate_base::path::canonical(&loaded.root).map_err(invalid)?;
    if cwd == root {
        return Ok(None);
    }
    let relative = cwd
        .strip_prefix(&root)
        .ok()
        .and_then(fastgate_base::path::slashes);
    let here = relative
        .as_deref()
        .map(|path| owners.owners_of_dir(path))
        .unwrap_or_default();
    if here.is_empty() {
        return Ok(flags.outside_boundaries.then(|| {
            Diagnostic::warning(&code::OUTSIDE_BOUNDARIES, format!(
                "the starting folder `{}` is outside every boundary. Check boundary paths or start in `{}`",
                cwd.display(), root.display()
            ))
        }));
    }
    let selected: BTreeSet<_> = targets.iter().filter_map(|name| of(loaded, name)).collect();
    if !flags.other_boundary
        || selected.is_empty()
        || here.iter().any(|name| selected.contains(name.as_str()))
    {
        return Ok(None);
    }
    let names = selected.into_iter().collect::<Vec<_>>().join(", ");
    Ok(Some(Diagnostic::warning(
        &code::OTHER_BOUNDARY,
        format!(
            "the starting folder belongs to {}. The run selected only {names}",
            here.join(", ")
        ),
    )))
}

fn inventory(
    loaded: &Loaded,
    (tracked, new): (&[String], &[String]),
    owners: &Owners,
    (includes, check_unowned): (bool, bool),
    look: Option<&Look>,
) -> Result<Vec<Diagnostic>, Failure> {
    let flags = &loaded.project.warnings;
    let (mut ignored, mut forced) = (Examples::default(), Examples::default());
    let mut open = Vec::new();
    let mut filters = BTreeMap::new();
    let redactor = std::cell::OnceCell::new();
    let visible = |path: &str| {
        redactor
            .get_or_init(|| fastgate_run::session::run_redactor(&loaded.config, None))
            .visible_ignored(Path::new(path))
            .is_some()
    };
    let alone = |path: &str, tracking| {
        is_code(path) && !owners.owns(path) && unowned::counts(loaded, path, tracking)
    };
    for path in tracked {
        if default_ignored_as(path, Tracking::Tracked) {
            if flags.tracked_ignored && !is_document(path) {
                ignored.ignored(path, None, &visible);
            }
            if includes {
                for name in owners.owners(path) {
                    let filter = match filters.entry(name.clone()) {
                        std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                        std::collections::btree_map::Entry::Vacant(e) => {
                            e.insert(Filter::new(&loaded.project, &name).map_err(invalid)?)
                        }
                    };
                    if filter.includes(path) {
                        forced.ignored(path, Some(&name), &visible);
                    }
                }
            }
        } else if check_unowned && alone(path, Tracking::Tracked) {
            open.push(path.as_str());
        }
    }
    if check_unowned {
        let new = new.iter().filter(|path| alone(path, Tracking::Untracked));
        open.extend(new.map(String::as_str));
    }
    let mut unowned = Examples::default();
    for path in unowned::no_settings_with_look(loaded, open, look) {
        unowned.add(path);
    }
    if includes {
        literal_includes(loaded, tracked, owners, &mut forced, &visible);
    }
    let mut notes = Vec::new();
    notes.extend(unowned.warning(&code::UNOWNED_CODE, "Add missing paths to a boundary"));
    notes.extend(ignored.warning(
        &code::TRACKED_IGNORED,
        "If a test reads one, name it in the `reads` of that test",
    ));
    notes.extend(forced.warning(&code::FORCE_INCLUDE, "These files count as inputs"));
    Ok(notes)
}

/// An exact include names its input before Git sees it, so the whole built-in list applies to it. The sorted index already supplied
/// every tracked example above. Globs need actual matching names, so leave them to that pass.
fn literal_includes(
    loaded: &Loaded,
    tracked: &[String],
    owners: &Owners,
    forced: &mut Examples,
    visible: &dyn Fn(&str) -> bool,
) {
    let project = &loaded.project;
    for (name, lane) in &project.boundary {
        for pattern in project.include.iter().chain(&lane.value.include) {
            let path = &pattern.value;
            if !path.contains(['*', '?', '[', '{', '\\', '!'])
                && default_ignored(path)
                && tracked.binary_search(path).is_err()
                && owners.owners(path).contains(name)
            {
                forced.ignored(path, Some(name), &visible);
            }
        }
    }
}

/// A large generated tree still produces one short warning per kind.
#[derive(Default)]
struct Examples {
    shown: Vec<String>,
    protected: usize,
    more: usize,
}

impl Examples {
    fn ignored(&mut self, path: &str, owner: Option<&str>, visible: &dyn Fn(&str) -> bool) {
        if self.shown.len() + self.protected >= 6 {
            self.more += 1;
        } else if !visible(path) {
            self.protected += 1;
        } else if let Some(owner) = owner {
            self.add(&format!("{owner} → {path}"));
        } else {
            self.add(path);
        }
    }

    fn add(&mut self, name: &str) {
        if self.shown.len() < 6 {
            self.shown.push(format!("`{}`", name.escape_debug()));
        } else {
            self.more += 1;
        }
    }

    fn warning(mut self, code: &'static Code, hint: &str) -> Option<Diagnostic> {
        if self.protected > 0 {
            self.shown
                .push(format!("{} protected file(s)", self.protected));
        }
        if self.shown.is_empty() {
            return None;
        }
        if self.more > 0 {
            self.shown.push(format!("and {} more", self.more));
        }
        let paths = self.shown.join(", ");
        Some(Diagnostic::warning(
            code,
            format!("{}: {paths}. {hint}", code.title),
        ))
    }
}
