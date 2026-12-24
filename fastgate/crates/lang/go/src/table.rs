//! What `fastgate check` finds in the reads table's `[go]` section, over the packages that the
//! tests of every Go target are built from: an error for each entry that names none of them, and a
//! warning for each package that builds C, SWIG or assembly code, because a target built from it
//! keeps no pass. The CLI hands the section in, so this crate reads no table itself.

use crate::listed;
use fastgate_diag::{Diagnostic, Location, codes::select::READS_TABLE_BAD};
use fastgate_workspace::config::{Loaded, RunKind};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

/// The `[go]` section of the reads table.
pub struct Section<'a> {
    /// Where the table lives, relative to the project's folder.
    pub file: &'a str,
    pub entries: Vec<Entry<'a>>,
}

/// One entry of the section.
pub struct Entry<'a> {
    /// The package it names, `None` for every program.
    pub package: Option<&'a str>,
    /// Where it is written.
    pub source: &'a Location,
}

/// Each package of the tests by its import path, with its folder and the code beside Go that it
/// builds, when it builds any.
type Known = BTreeMap<String, (PathBuf, Option<&'static str>)>;

/// What `fastgate check` finds in `section`, over every Go target of `loaded`.
pub fn check_table(loaded: &Loaded, section: &Section<'_>) -> Vec<Diagnostic> {
    let known = match packages(loaded) {
        Ok(Some(known)) => known,
        Ok(None) => return Vec::new(),
        Err(why) => {
            let cause = format!(
                "the programs in the `[go]` section of `{}` were not checked, because Go did not \
                 list the packages: {why}",
                section.file
            );
            return vec![Diagnostic::warning(&READS_TABLE_BAD, cause)];
        }
    };
    let entries = section.entries.iter();
    let wrong = entries.filter_map(|entry| unknown(&loaded.root, &known, section.file, entry));
    wrong.chain(native(&known, section.file)).collect()
}

/// The packages that the tests of each Go target are built from, `None` without a Go target.
fn packages(loaded: &Loaded) -> Result<Option<Known>, String> {
    let mut asked = BTreeSet::new();
    let mut known = Known::new();
    for run in loaded.config.runs.values() {
        let RunKind::Go(go) = &run.kind else {
            continue;
        };
        let cwd = run.cwd.as_deref().unwrap_or(&loaded.root);
        if !asked.insert((cwd, &go.packages, &run.env)) {
            continue;
        }
        for own in list(cwd, &go.packages, &run.env)?.own {
            let (_, why) = known.entry(own.path).or_insert((own.dir, None));
            *why = why.or(own.native);
        }
    }
    Ok((!asked.is_empty()).then_some(known))
}

/// What `go list` says of `packages` and of every package their tests are built from, asked in
/// `cwd` with the target's variables `env`.
fn list(
    cwd: &Path,
    packages: &[String],
    env: &BTreeMap<String, String>,
) -> Result<listed::Listed, String> {
    let mut command = Command::new("go");
    command
        .current_dir(cwd)
        .args(listed::args(packages, listed::FILES))
        .envs(env)
        // A check downloads nothing: a module that is not at hand leaves the section unchecked, and
        // a Go that a version manager has not installed fails.
        .env("GOPROXY", "off")
        .envs(fastgate_base::env::ASK_ONLY);
    let out = fastgate_base::started::asking(|| fastgate_base::launch::output(&mut command))
        .map_err(|why| format!("`go` did not start: {why}"))?;
    if !out.status.success() {
        let said = String::from_utf8_lossy(&out.stderr);
        return Err(said.lines().next().unwrap_or("it failed").to_owned());
    }
    listed::read(&String::from_utf8_lossy(&out.stdout))
}

/// An error for an entry that names no package of the tests. One that names a package's folder
/// is told the package's import path.
fn unknown(root: &Path, known: &Known, file: &str, entry: &Entry<'_>) -> Option<Diagnostic> {
    let name = entry.package.filter(|name| !known.contains_key(*name))?;
    let real = |folder: &Path| fastgate_base::path::canonical(folder).ok();
    let folder = real(&root.join(name));
    let held = known
        .iter()
        .find(|(_, (dir, _))| folder.is_some() && real(dir) == folder);
    let hint = match held {
        Some((path, _)) => {
            format!("the folder `{name}` holds one, so write its import path `{path}`")
        }
        None => "an entry names a package by its import path, as `go list` prints it".to_owned(),
    };
    let cause = format!(
        "`{file}`: there is no package `{name}` that a Go target's tests are built from; {hint}"
    );
    Some(Diagnostic::error(&READS_TABLE_BAD, cause).at(entry.source.clone()))
}

/// A warning for each package that builds C, SWIG or assembly code: Go's build cache does not see
/// a header that such code includes from outside its folder, so no table can say when a build of
/// it is fresh, and a target built from it keeps no pass.
fn native(known: &Known, file: &str) -> Vec<Diagnostic> {
    let builds = known
        .iter()
        .filter_map(|(path, (_, builds))| Some((path, (*builds)?)));
    let warning = |(name, builds): (&String, &str)| {
        let cause = format!(
            "`{file}`: the package `{name}` {builds}, whose headers Go's build cache does not see, \
             so a Go target built from it keeps no pass"
        );
        Diagnostic::warning(&READS_TABLE_BAD, cause)
    };
    builds.map(warning).collect()
}
