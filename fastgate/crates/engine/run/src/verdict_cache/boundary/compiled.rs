//! The files that a target's build or a type check read and that no line of the config leads to. An
//! edit to one selects its target from the project's list, and a warning names the line that needs
//! no list.

use crate::language::Languages;
use crate::process::redact::Redactor;
use crate::verdict_cache::{Run, compiled::Extras, settings::Place, snapshot::Snapshot};
use fastgate_diag::{Diagnostic, codes::config::COMPILED_READ};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::select::{Routes, Rung, SelectionKind};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

impl Extras {
    /// The key covers declared inputs already. Of the rest, stamp each local
    /// module once, using the same revision check as the file watch.
    pub(in crate::verdict_cache) fn loaded(
        &mut self,
        before: &Snapshot,
        root: &Path,
        paths: &BTreeSet<PathBuf>,
    ) -> Result<(), fastgate_cache::Unkeyable> {
        let top = before.files.root();
        for path in paths.iter().filter(|p| local_module(p)) {
            let absolute = root.join(path);
            if before.inputs().lists(&absolute) || self.named.contains(&absolute) {
                continue;
            }
            let Ok(relative) = absolute.strip_prefix(top) else {
                continue;
            };
            let Some(name) = fastgate_base::path::slashes(relative) else {
                continue;
            };
            // A new file is usually one the tests wrote. The normal watch handles
            // ignored files, including the tools' own temporary folders.
            if !before.files.lists(relative) {
                continue;
            }
            match loaded_stamp(top, relative, before.looked) {
                Ok(Some(stamp)) => {
                    self.named.insert(absolute);
                    self.stamps.push(stamp);
                }
                Err(()) if !before.files.is_untracked(&name) => {
                    return Err(fastgate_cache::Unkeyable::new(format!(
                        "the loaded file `{name}` changed during the run, so the pass was not stored"
                    )));
                }
                _ => {}
            }
        }
        Ok(())
    }
}

/// Never follow a link out of the checkout. Use the last write time on systems
/// where the file identity supplies no change time.
fn loaded_stamp(
    top: &Path,
    relative: &Path,
    began: (i64, i64),
) -> Result<Option<fastgate_cache::input::InputStamp>, ()> {
    use fastgate_base::fs::inspect;
    let meta = match inspect::metadata(top, relative) {
        Ok(Some(meta)) if meta.is_file() => meta,
        Ok(None) => return Err(()),
        _ => return Ok(None),
    };
    let path = top.join(relative);
    let was = inspect::Identity::from_path(&path, &meta).map_err(|_| ())?;
    let modified = || fastgate_base::time::unix(meta.modified().ok()?);
    if was.changed().or_else(modified).is_none_or(|t| t >= began) {
        return Err(());
    }
    super::observed::stamp_unchanged(&path, &was).map(Some)
}

fn local_module(path: &Path) -> bool {
    use std::path::Component;
    const SKIP: &[&str] = &[
        "node_modules",
        ".venv",
        "site-packages",
        "__pycache__",
        ".git",
    ];
    !fastgate_base::forbidden(path) && path.components().all(|part| {
        matches!(part, Component::Normal(name) if !SKIP.contains(&name.to_str().unwrap_or_default()))
    })
}

/// The most files the warning of a run names.
const SHOWN: usize = 5;

impl Run<'_> {
    /// Adds what a build of `target` named to the project's list, with those of its strays and of
    /// the files that a type check says it read that the config does not lead from. Warns once of
    /// what is new there. A run of `some_cases` of a target says nothing of the rest.
    pub(in crate::verdict_cache) fn list_read(
        &mut self,
        (target, some_cases): (&str, bool),
        before: &Snapshot,
        build: Option<&Extras>,
    ) {
        if some_cases {
            return;
        }
        // The build's paths have their links resolved, and a checkout can be opened through one.
        let top = &self.place.repo.top;
        let real = fastgate_base::path::canonical(top).unwrap_or_else(|_| top.clone());
        let below = |path: &Path| {
            let path = path.strip_prefix(&real).or_else(|_| path.strip_prefix(top));
            fastgate_base::path::slashes(path.ok()?).filter(|path| !path.is_empty())
        };
        let of = |paths: &BTreeSet<PathBuf>| -> Vec<String> {
            paths.iter().filter_map(|path| below(path)).collect()
        };
        let mut beside = build.map_or_else(Vec::new, |build| of(&build.strays));
        beside.extend(self.types_read(target, before, &below));
        let prefix = self.place.repo.prefix.clone();
        let mut read = beside_config(self.loaded, target, beside, &prefix);
        read.extend(build.into_iter().flat_map(|build| of(&build.named)));
        let read: BTreeSet<_> = read.into_iter().collect();
        if read.is_empty() {
            return;
        }
        let Some(settings) = self.loaded.counted(target) else {
            return;
        };
        let settings = self.store.fact_part_hex(&settings);
        let new = self.store.keep_compiled(target, settings, &read);
        let known = (self.loaded, self.languages);
        let shown = warning(known, (target, &new), &prefix, self.redactor(), SHOWN);
        self.wrong.extend(shown);
    }

    /// The files that Git lists and that the type check `name` says it read. Its key holds every
    /// file of the language, so a gate would else miss an edit to one that the check imports from a
    /// boundary it does not use.
    fn types_read(
        &self,
        name: &str,
        before: &Snapshot,
        below: &dyn Fn(&Path) -> Option<String>,
    ) -> Vec<String> {
        let target = self.loaded.config.model.targets.get(name);
        let types = target.is_some_and(|target| target.rung == Rung::Typecheck);
        let Some(over) = self.coverage.get(name).filter(|_| types) else {
            return Vec::new();
        };
        let covered = over
            .files
            .covered
            .iter()
            .map(|path| self.loaded.root.join(path));
        let read = covered.chain(over.read.iter().map(PathBuf::from));
        let read = read.filter_map(|path| below(&path));
        read.filter(|path| before.files.lists(Path::new(path)))
            .collect()
    }
}

/// Those of `read`, named from the checkout's top, whose edit does not lead to `target` by the
/// config alone. `prefix` is the project's folder below the top.
fn beside_config(loaded: &Loaded, target: &str, read: Vec<String>, prefix: &str) -> Vec<String> {
    let routes = Routes::new(&loaded.compiled);
    let names = loaded.config.run_as(target).collect();
    let leads = |own: &str| routes.lead(own, &names).is_ok_and(|leads| leads);
    let is_led = |path: &String| path.strip_prefix(prefix).is_some_and(leads);
    read.into_iter().filter(|path| !is_led(path)).collect()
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
    if !can_be_missed(loaded, target) {
        return None;
    }
    let is_dir = |path: &str| loaded.root.join(path).is_dir();
    let settings = Place::of(languages, (loaded, prefix), target);
    let read = read
        .iter()
        .filter(|path| !settings.iter().any(|place| place.takes(path)));
    let own = read.filter_map(|path| path.strip_prefix(prefix));
    let own = own.filter(|path| loaded.root.join(path).exists());
    let edited = |path: &str| match is_dir(path) {
        true => format!("{path}/any"),
        false => path.to_owned(),
    };
    let edits: Vec<String> = own.clone().map(edited).collect();
    let beside: BTreeSet<String> = beside_config(loaded, target, edits, "")
        .into_iter()
        .collect();
    let paths: Vec<String> = own
        .filter(|path| beside.contains(&edited(path)))
        .filter_map(|path| redactor.visible_ignored(Path::new(path)))
        .map(|path| match is_dir(&path) {
            true => format!("{path}/**"),
            false => path,
        })
        .collect();
    (!paths.is_empty()).then(|| said_of(loaded, target, &paths, most))
}

/// Whether a machine that never built `target` can miss an edit that a warning would tell of. No
/// change selects a target that runs by name alone. `reads` starts no lint, and the tests of its
/// code say the same of the same files.
fn can_be_missed(loaded: &Loaded, target: &str) -> bool {
    let targets = &loaded.config.model.targets;
    let mut run = loaded
        .config
        .run_as(target)
        .filter_map(|name| targets.get(name));
    run.any(|target| {
        let has_reads = matches!(target.rung, Rung::Test | Rung::Typecheck);
        has_reads && target.selection != SelectionKind::OptIn
    })
}

fn said_of(loaded: &Loaded, target: &str, paths: &[String], most: usize) -> Diagnostic {
    let shown = &paths[..paths.len().min(most)];
    let shown: Vec<_> = shown.iter().map(|path| format!("{path:?}")).collect();
    let more = match paths.len().saturating_sub(most) {
        0 => String::new(),
        more => format!(" and {more} more, which `fastgate check` names"),
    };
    let (reads, place) = match loaded.config.checks.contains_key(target) {
        true => ("", "`reads`".to_owned()),
        false => ("the build of ", format!("`reads` of `{target}`")),
    };
    Diagnostic::warning(
        &COMPILED_READ,
        format!(
            "{reads}`{target}` reads files that its boundary and `reads` leave out: {}{more}. An \
             edit to one selects `{target}` only where fastgate has seen it read the file. For \
             every machine, add them to {place} in {}, or a boundary that holds them to `uses`",
            shown.join(", "),
            loaded.spot(target).file.display()
        ),
    )
    .of_check(target)
}
