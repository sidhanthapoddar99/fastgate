//! What a pass of a Go target depends on beside the files of the checkout: the Go release, its
//! settings, the C compiler it calls, and the files that its packages are built from, because a
//! generated one can be in a folder that Git ignores. With them, the files that set how the
//! modules build, and the folder of each package, which a key that the reads table narrows counts
//! in place of the whole module. Whatever this cannot place is an error, so the target runs fresh.

use crate::goflags;
use crate::listed::{self, Listed};
use crate::settings::Settings;
use fastgate_base::executable::candidates;
use fastgate_run::language::{Ask, Ignored, PassInputs, Settles, ToolQuery};
use fastgate_workspace::config::{Run, RunKind};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// The questions of Go's release and of its settings.
const VERSION: [&str; 1] = ["version"];
const SETTINGS: [&str; 2] = ["env", "-json"];

/// What a pass of the Go target `run` depends on. `ask` runs Go in the target's environment.
pub(crate) fn inputs(root: &Path, run: &Run, ask: &Ask<'_>) -> Result<PassInputs, String> {
    let RunKind::Go(go) = &run.kind else {
        return Err("the target is not a Go target".into());
    };
    let cwd = run.cwd.as_deref().unwrap_or(root);
    let question = |program: &str, args: &[&str]| ask(&query(cwd, program, args));
    let mut list = vec!["list", "-deps", "-test", listed::FIELDS];
    list.extend(go.packages.iter().map(String::as_str));
    // Each answer takes Go's start, so the three are asked at the same moment.
    let (version, settings, printed) = std::thread::scope(|threads| {
        let version = threads.spawn(|| question("go", &VERSION));
        let settings = threads.spawn(|| question("go", &SETTINGS));
        let printed = question("go", &list);
        let failed = || "a question to Go did not end".to_owned();
        (
            version.join().unwrap_or_else(|_| Err(failed())),
            settings.join().unwrap_or_else(|_| Err(failed())),
            printed,
        )
    });
    let settings = Settings::read(&settings?)?;
    let mut found = PassInputs {
        facts: vec![("go".to_owned(), version?), settings.fact()],
        ignored: Ignored::OwnPackages,
        unlisted: settings.unlisted(),
        ..PassInputs::default()
    };
    let files = beside(&settings, (cwd, run), &question, &mut found);
    let listed = listed::read(&printed?)?;
    let foreign = foreign_c(&listed, &settings, &run.env);
    found.unlisted = found.unlisted.take().or(foreign);
    own(listed, (settings.vendor(), files), &mut found)?;
    Ok(found)
}

/// The files beside the checkout's that set how the programs build: the workspace's, the C
/// compilers' and the profile that `-pgo` names. A profile that is no file leaves the reads of the
/// build unlisted.
fn beside(
    settings: &Settings,
    (cwd, run): (&Path, &Run),
    question: &Question<'_>,
    found: &mut PassInputs,
) -> Vec<PathBuf> {
    let search = run.env.get("PATH").map_or_else(
        || std::env::var_os("PATH").unwrap_or_default(),
        OsString::from,
    );
    let mut files = settings.work();
    files.extend(compilers(
        settings,
        (cwd, &search),
        question,
        &mut found.facts,
    ));
    match settings.profile(cwd) {
        Ok(profile) => files.extend(profile),
        Err(why) => found.unlisted = found.unlisted.take().or(Some(why)),
    }
    files
}

/// Why C code of a package that is not the person's own may read files of the checkout that no
/// tool names: a released or vendored package with C, SWIG or assembly code, whose flags can name
/// any folder, or Go's own C code built with flags or include paths that someone set.
fn foreign_c(
    listed: &Listed,
    settings: &Settings,
    env: &BTreeMap<String, String>,
) -> Option<String> {
    if let Some(why) = &listed.foreign {
        return Some(why.clone());
    }
    let package = listed.standard_cgo.as_ref()?;
    let changed = settings.c_changed(env)?;
    Some(format!(
        "`{changed}` is set, and Go's own `{package}` builds C code with it, which can read files \
         that no tool names"
    ))
}

/// Asks a program of Go's environment, with its arguments, and gives what it printed.
type Question<'a> = dyn Fn(&str, &[&str]) -> Result<String, String> + 'a;

/// The version report of each C compiler that Go calls, as a fact, and the file of each word of
/// its setting that names a program, by its path or found on `search`, Go's `PATH`: a script of
/// the checkout can change what it builds and report the same version. The words are split as Go
/// splits them.
fn compilers(
    settings: &Settings,
    (cwd, search): (&Path, &OsStr),
    question: &Question<'_>,
    facts: &mut Vec<(String, String)>,
) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for compiler in settings.compilers() {
        let words: Vec<String> = goflags::words(compiler.as_bytes())
            .map(|word| String::from_utf8_lossy(word).into_owned())
            .collect();
        let Some((program, args)) = words.split_first() else {
            continue;
        };
        let mut args: Vec<&str> = args.iter().map(String::as_str).collect();
        args.push("--version");
        let told = question(program, &args);
        // Without one, Go builds no C code and says so.
        facts.push((compiler.to_owned(), told.unwrap_or_default()));
        for word in &words {
            let found = candidates(cwd, search, word).find(|path| path.is_file());
            files.extend(found.and_then(|path| fastgate_base::path::canonical(path).ok()));
        }
    }
    files
}

/// The question `program` with `args`, asked from `cwd`.
fn query(cwd: &Path, program: &str, args: &[&str]) -> ToolQuery {
    ToolQuery {
        program: program.into(),
        args: args.iter().map(|&arg| arg.into()).collect(),
        cwd: cwd.to_owned(),
    }
}

/// What settles Go's list of packages beside the checkout's files: Go's release and its settings,
/// which hold the platform, the build tags, the module mode and the files that name the modules.
/// The settings count as the key holds them, because one names a new temporary folder each time.
/// Every other question is asked again once the run's commands ran.
pub(crate) fn settled_by(asked: &ToolQuery) -> Vec<Settles> {
    let lists = asked.program == "go" && asked.args.first().is_some_and(|word| word == "list");
    if !lists {
        return Vec::new();
    }
    let release = Settles {
        query: query(&asked.cwd, "go", &VERSION),
        counted: str::to_owned,
        rests_on: |_| Some(Vec::new()),
    };
    let settings = Settles {
        query: query(&asked.cwd, "go", &SETTINGS),
        counted: counted_settings,
        rests_on: module_files,
    };
    vec![release, settings]
}

/// The files that name the main modules, `go.mod` and `go.work`, as `go env -json` printed them.
/// Each one decides the list, also one outside the checkout. `None` for text that is not settings.
fn module_files(printed: &str) -> Option<Vec<PathBuf>> {
    let settings = Settings::read(printed).ok()?;
    let named = ["GOMOD", "GOWORK"].map(|name| settings.get(name));
    let named = named
        .into_iter()
        .filter(|file| !matches!(*file, "" | "off"));
    Some(named.map(PathBuf::from).collect())
}

/// The settings that `go env -json` printed, as a key holds them. Text that is not settings counts
/// whole.
fn counted_settings(printed: &str) -> String {
    let fact = Settings::read(printed).map(|settings| settings.fact().1);
    fact.unwrap_or_else(|_| printed.to_owned())
}

/// The folders of the person's own modules that the tests are built from, the folder of each of
/// their packages and the files that they are built from, with each module's `go.mod`, and those
/// of them that need an entry of their own in the reads table. `beside` are files that set how
/// they build. Vendored code is built from the folder of the `vendor` list, which is then a
/// package of its own.
fn own(
    listed: Listed,
    (vendor, beside): (Option<PathBuf>, Vec<PathBuf>),
    found: &mut PassInputs,
) -> Result<(), String> {
    let mut folders = BTreeSet::new();
    let mut packages: BTreeSet<PathBuf> = vendor
        .iter()
        .filter_map(|list| list.parent())
        .map(Path::to_owned)
        .collect();
    let mut files: BTreeSet<PathBuf> = vendor.into_iter().chain(beside).collect();
    let mut promised = BTreeSet::new();
    for own in listed.own {
        folders.insert(own.module);
        packages.insert(own.dir);
        files.extend(own.files.into_iter().chain(own.go_mod));
        promised.extend(own.promise.map(|_| own.path));
    }
    if let Some(private) = files.iter().find(|path| fastgate_base::forbidden(path)) {
        let shown = private.display();
        return Err(format!("a package is built from the private file {shown}"));
    }
    if folders.is_empty() {
        return Err("`go list` named no package of this checkout".into());
    }
    let releases = listed.releases.into_iter().collect::<Vec<_>>().join("\n");
    found.facts.push(("modules".to_owned(), releases));
    found.folders = folders.into_iter().collect();
    found.packages = packages.into_iter().collect();
    found.files = files.into_iter().collect();
    found.promised = promised.into_iter().collect();
    Ok(())
}

#[cfg(test)]
mod tests;
