//! Explain a surprising scope once, before workers divide the selected targets. Inspect the
//! names in Git's index and the config without descending into ignored folders.

pub(crate) mod unowned;

use crate::frame::spec::Failure;
use fastgate_diag::{Code, Diagnostic, codes::config as code};
use fastgate_workspace::boundary::{
    Filter, Owners, Tracking, default_ignored, default_ignored_as, is_code,
};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::git::{Repo, in_a_checkout};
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

pub(crate) fn warnings(
    loaded: &Loaded,
    targets: &[String],
    tracked: Option<&[String]>,
) -> Result<Vec<Diagnostic>, Failure> {
    warnings_with(loaded, targets, tracked, || {
        Repo::open_kept(&loaded.root)?.tracked()
    })
}

pub(crate) fn warnings_with(
    loaded: &Loaded,
    targets: &[String],
    tracked: Option<&[String]>,
    list: impl FnOnce() -> fastgate_diag::Result<Vec<String>>,
) -> Result<Vec<Diagnostic>, Failure> {
    let project = &loaded.project;
    let flags = project.warnings;
    let includes = flags.force_include
        && (!project.include.is_empty()
            || project
                .boundary
                .values()
                .any(|b| !b.value.include.is_empty()));
    let files = flags.unowned_code || flags.tracked_ignored || includes;
    if !files && !flags.project_dir_check {
        return Ok(Vec::new());
    }
    let owners = Owners::new(project).map_err(invalid)?;
    let mut notes = Vec::new();
    if flags.project_dir_check {
        notes.extend(directory(loaded, targets, &owners)?);
    }
    if files {
        let listed;
        let names = match tracked {
            Some(paths) => paths,
            None if !in_a_checkout(&loaded.root) => &[][..],
            None => {
                listed = list()?;
                &listed
            }
        };
        notes.extend(inventory(loaded, names, &owners, includes)?);
    }
    Ok(notes)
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
    tracked: &[String],
    owners: &Owners,
    includes: bool,
) -> Result<Vec<Diagnostic>, Failure> {
    let flags = &loaded.project.warnings;
    let (mut unowned, mut ignored, mut forced) = (
        Examples::default(),
        Examples::default(),
        Examples::default(),
    );
    let mut filters = BTreeMap::new();
    let redactor = std::cell::OnceCell::new();
    let visible = |path: &str| {
        redactor
            .get_or_init(|| fastgate_run::session::run_redactor(&loaded.config, None))
            .visible_ignored(Path::new(path))
            .is_some()
    };
    for path in tracked {
        if default_ignored_as(path, Tracking::Tracked) {
            if flags.tracked_ignored {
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
        } else if flags.unowned_code && !owners.owns(path) && is_code(path) {
            unowned.add(path);
        }
    }
    if includes {
        literal_includes(loaded, tracked, owners, &mut forced, &visible);
    }
    let mut notes = Vec::new();
    notes.extend(unowned.warning(&code::UNOWNED_CODE, "Add missing paths to a boundary"));
    notes.extend(ignored.warning(
        &code::TRACKED_IGNORED,
        "Check whether these files belong in Git",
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
