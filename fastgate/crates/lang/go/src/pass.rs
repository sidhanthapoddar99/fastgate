//! What a pass of a Go target depends on beside the files of the checkout: the Go release, its
//! settings, the C compiler it calls, and the files that its packages are built from, because a
//! generated one can be in a folder that Git ignores. With them, the files that set how the
//! modules build, and the folder of each package, which a key that the reads table narrows counts
//! in place of the whole module. Whatever this cannot place is an error, so the target runs fresh.

#[path = "pass/gomod.rs"]
mod gomod;

use crate::goflags;
use crate::listed::{self, Listed};
use crate::settings::Settings;
use fastgate_base::executable::{candidates, is_executable};
use fastgate_run::language::{Ask, Ignored, PassInputs, SettledAnswer, Settles, ToolQuery};
use fastgate_workspace::config::{Run, RunKind};
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

/// The questions of Go's release and of its settings.
const VERSION: [&str; 1] = ["version"];
const SETTINGS: [&str; 2] = ["env", "-json"];

type ListedKey = (usize, [u8; 32]);

/// Per-run cache of parsed `go list` outputs keyed by `(byte_len, sha256)` so a retained lookup
/// does not deserialize the same JSON stream twice across `settled_answer` and `inputs`.
#[derive(Default)]
pub(crate) struct ListedCache(Mutex<BTreeMap<ListedKey, Arc<Listed>>>);

impl ListedCache {
    pub(crate) fn read(&self, printed: &str) -> Result<Arc<Listed>, String> {
        let key = (printed.len(), Sha256::digest(printed.as_bytes()).into());
        if let Some(hit) = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&key)
        {
            return Ok(Arc::clone(hit));
        }
        let parsed = Arc::new(listed::read(printed)?);
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key, Arc::clone(&parsed));
        Ok(parsed)
    }
}

thread_local! {
    /// Local replacement manifests resolved by `settled_answer` during the active `inputs` call on
    /// this thread, so `beside` does not re-read `go.mod` in the same observation.
    static OBSERVED_REPLACES: RefCell<Option<(PathBuf, Vec<PathBuf>)>> = const { RefCell::new(None) };
}

struct ClearObservedReplaces;

impl Drop for ClearObservedReplaces {
    fn drop(&mut self) {
        OBSERVED_REPLACES.with(|slot| *slot.borrow_mut() = None);
    }
}

/// What a pass of the Go target `run` depends on. `ask` runs Go in the target's environment.
pub(crate) fn inputs(
    root: &Path,
    run: &Run,
    ask: &Ask<'_>,
    cache: &ListedCache,
) -> Result<PassInputs, String> {
    let _clear = ClearObservedReplaces;
    let RunKind::Go(go) = &run.kind else {
        return Err("the target is not a Go target".into());
    };
    let cwd = run.cwd.as_deref().unwrap_or(root);
    let question =
        |program: &str, args: &[&str]| ask(&ToolQuery::new(program, args.iter().copied(), cwd));
    let list: Vec<_> = listed::args(&go.packages, listed::FILES).collect();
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
        build_outputs: settings.outputs(cwd),
        facts: vec![("go".to_owned(), version?), settings.fact()],
        ignored: Ignored::OwnPackages,
        unlisted: settings.unlisted(),
        ..PassInputs::default()
    };
    let top = fastgate_base::path::canonical(root).map_err(|why| why.to_string())?;
    let (files, compiler) = beside(&settings, (&top, cwd, run), ask, &question, &mut found);
    let listed = cache.read(&printed?)?;
    if let Some(why) = native(&listed, &settings, &run.env, compiler) {
        return Err(why);
    }
    own(&listed, (settings.vendor(), files), &mut found)?;
    Ok(found)
}

/// The files beside the checkout's, `top`, that set how the programs build: the workspace's, the C
/// compilers' and the profile that `-pgo` names, and why a C compiler setting may lead C code into
/// the checkout. A profile that is no file leaves the reads of the build unlisted.
fn beside(
    settings: &Settings,
    (top, cwd, run): (&Path, &Path, &Run),
    ask: &Ask<'_>,
    question: &Question<'_>,
    found: &mut PassInputs,
) -> (Vec<PathBuf>, Option<String>) {
    let search = run.env.get("PATH").map_or_else(
        || std::env::var_os("PATH").unwrap_or_default(),
        OsString::from,
    );
    let mut files = settings.work();
    if matches!(settings.get("GOWORK"), "" | "off") {
        let gomod_path = settings.get("GOMOD");
        if !matches!(gomod_path, "" | "off" | "/dev/null" | "NUL") {
            let path = Path::new(gomod_path);
            let cached = OBSERVED_REPLACES.with(|slot| {
                let mut slot = slot.borrow_mut();
                slot.as_ref()
                    .is_some_and(|(seen, _)| seen == path)
                    .then(|| slot.take().map(|(_, manifests)| manifests))
                    .flatten()
            });
            let replaces = cached
                .or_else(|| gomod::local_replace_manifests(path, cwd, ask).ok())
                .unwrap_or_default();
            files.extend(replaces);
        }
    }
    let compilers = compilers(settings, (top, cwd, &search), question, &mut found.facts);
    files.extend(compilers.files);
    match settings.profile(cwd) {
        Ok(profile) => files.extend(profile),
        Err(why) => found.unlisted = found.unlisted.take().or(Some(why)),
    }
    (files, compilers.odd)
}

/// Why Go's build cache may hand the tests an object built before an edit, so that no pass of the
/// target may be kept: a package of the person's own, or a released or vendored one, builds C,
/// SWIG or assembly code, and the cache does not see a header that it includes from outside its
/// folder; or Go's own C code is built with flags, include paths or a compiler setting, `compiler`,
/// that someone changed and that can lead it to headers of the checkout.
fn native(
    listed: &Listed,
    settings: &Settings,
    env: &BTreeMap<String, String>,
    compiler: Option<String>,
) -> Option<String> {
    let kept = "whose headers Go's build cache does not see, so no pass of the target is kept";
    let own = listed.own.iter().find_map(|own| {
        let builds = own.native?;
        Some(format!("`{}` {builds}", own.path))
    });
    if let Some(builds) = own.or_else(|| listed.foreign.clone()) {
        return Some(format!("{builds}, {kept}"));
    }
    if let Err(why) = listed.verify_assembly(settings) {
        return Some(format!("{why}, so no pass of the target is kept"));
    }
    let package = listed.standard_cgo.as_ref()?;
    let changed = settings
        .c_changed(env)
        .map(|name| format!("`{name}` is set"));
    Some(format!(
        "{}, and Go's own `{package}` builds C code with it, {kept}",
        changed.or(compiler)?
    ))
}

/// Asks a program of Go's environment, with its arguments, and gives what it printed.
type Question<'a> = dyn Fn(&str, &[&str]) -> Result<String, String> + 'a;

/// The C compilers that Go calls, as the key counts them.
#[derive(Default)]
struct Compilers {
    /// Each file that a compiler setting's program may be, found on Go's `PATH`.
    files: Vec<PathBuf>,
    /// Why a setting may lead C code into the checkout: it holds arguments, such as `-I`, or its
    /// program is one of the checkout's, which can pass any.
    odd: Option<String>,
}

/// The version report of each C compiler that Go calls, as a fact, and each file that its program
/// may be: each one its name finds by its path or on `search`, Go's `PATH`, with whether it is a
/// program, because Go starts the first one that is, and a script of the checkout can change what
/// it builds and report the same version. The words are split as Go splits them.
fn compilers(
    settings: &Settings,
    (top, cwd, search): (&Path, &Path, &OsStr),
    question: &Question<'_>,
    facts: &mut Vec<(String, String)>,
) -> Compilers {
    let mut found = Compilers::default();
    for (name, setting) in settings.compilers() {
        let words: Vec<String> = goflags::words(setting.as_bytes())
            .map(|word| String::from_utf8_lossy(word).into_owned())
            .collect();
        let Some((program, args)) = words.split_first() else {
            continue;
        };
        if !args.is_empty() {
            found
                .odd
                .get_or_insert_with(|| format!("`{name}` holds arguments"));
        }
        let mut asked: Vec<&str> = args.iter().map(String::as_str).collect();
        asked.push("--version");
        // Without one, Go builds no C code and says so.
        let told = question(program, &asked).unwrap_or_default();
        facts.push((name.to_owned(), told));
        let mut lines = Vec::new();
        for path in candidates(cwd, search, program).filter(|path| path.is_file()) {
            let kind = if is_executable(&path) {
                "program"
            } else {
                "file"
            };
            lines.push(format!("{}: {kind}", path.display()));
            let Ok(real) = fastgate_base::path::canonical(&path) else {
                continue;
            };
            if real.starts_with(top) {
                found
                    .odd
                    .get_or_insert_with(|| format!("`{name}` is a program of the checkout"));
            }
            found.files.push(real);
        }
        facts.push((format!("{name} found"), lines.join("\n")));
    }
    found
}

/// What settles Go's list of packages and `go mod edit -json` beside the checkout's files: Go's
/// release and, for `go list`, its settings (which hold the platform, build tags, module mode, and
/// main module path). Every other question is asked again once the run's commands ran.
pub(crate) fn settled_by(asked: &ToolQuery) -> Vec<Settles> {
    if asked.program != "go" {
        return Vec::new();
    }
    let release = || Settles {
        query: ToolQuery::new("go", VERSION, &asked.cwd),
        counted: str::to_owned,
        rests_on: |_| Some(Vec::new()),
    };
    if asked.args.first().is_some_and(|word| word == "list") {
        let settings = Settles {
            query: ToolQuery::new("go", SETTINGS, &asked.cwd),
            counted: counted_settings,
            rests_on: module_files,
        };
        return vec![release(), settings];
    }
    if is_mod_edit_json(asked) {
        return vec![release()];
    }
    Vec::new()
}

fn is_mod_edit_json(asked: &ToolQuery) -> bool {
    asked.program == "go"
        && asked.args.len() == 4
        && asked.args[0] == "mod"
        && asked.args[1] == "edit"
        && asked.args[2] == "-json"
}

/// The files that name the main module and vendor list, as `go env -json` printed them. Workspace
/// mode loads every member's manifest and GOPATH / outside-module runs have no single manifest, so
/// both return `None` to ask Go afresh.
fn module_files(printed: &str) -> Option<Vec<PathBuf>> {
    let settings = Settings::read(printed).ok()?;
    if !matches!(settings.get("GOWORK"), "" | "off") {
        return None;
    }
    let gomod = settings.get("GOMOD");
    if matches!(gomod, "" | "off" | "/dev/null" | "NUL") {
        return None;
    }
    let gomod_path = Path::new(gomod);
    let mut files = vec![gomod_path.to_owned()];
    if let Some(sum) = gomod::sum_beside(gomod_path) {
        files.push(sum);
    }
    if let Some(vendor) = settings.vendor() {
        files.push(vendor);
    }
    Some(files)
}

/// The checkout files and module folders that an earlier `go list` or `go mod edit -json` answer
/// rests on. For `go list`, includes every own or replaced module's `go.mod` and `go.sum`, every
/// local directory replacement manifest decoded by Go, every listed own or vendored source/embed
/// file, and every own module folder.
pub(crate) fn settled_answer(
    asked: &ToolQuery,
    printed: &str,
    settlers: &[(&ToolQuery, &str)],
    ask: &Ask<'_>,
    cache: &ListedCache,
) -> Option<SettledAnswer> {
    if is_mod_edit_json(asked) {
        return Some(SettledAnswer {
            files: vec![PathBuf::from(&asked.args[3])],
            ..SettledAnswer::default()
        });
    }
    let lists = asked.program == "go" && asked.args.first().is_some_and(|word| word == "list");
    if !lists {
        return Some(SettledAnswer::default());
    }
    let listed = cache.read(printed).ok()?;
    if listed.own.is_empty() {
        return None;
    }
    let settings = settlers
        .iter()
        .find(|(query, _)| query.program == "go" && query.args == SETTINGS)
        .and_then(|(_, raw)| Settings::read(raw).ok());
    let vendor = settings.as_ref().and_then(Settings::vendor);
    let mut files = BTreeSet::new();
    let mut folders = BTreeSet::new();
    let mut go_mods = BTreeSet::new();
    if let Some(settings) = &settings
        && matches!(settings.get("GOWORK"), "" | "off")
    {
        let gomod = settings.get("GOMOD");
        if !matches!(gomod, "" | "off" | "/dev/null" | "NUL") {
            let gomod_path = Path::new(gomod);
            let replaces = gomod::local_replace_manifests(gomod_path, &asked.cwd, ask).ok()?;
            OBSERVED_REPLACES
                .with(|slot| *slot.borrow_mut() = Some((gomod_path.to_owned(), replaces.clone())));
            files.extend(replaces);
        }
    }
    for own in &listed.own {
        folders.insert(own.module.clone());
        if let Some(go_mod) = &own.go_mod {
            go_mods.insert(go_mod.clone());
        }
        files.extend(own.files.iter().cloned());
    }
    for go_mod in go_mods {
        files.extend(gomod::sum_beside(&go_mod));
        files.insert(go_mod);
    }
    files.extend(vendored_files(&listed, vendor.as_deref()));
    let outputs = settings
        .map(|settings| settings.outputs(&asked.cwd))
        .unwrap_or_default();
    let skip_ignored = if listed.has_embeds || pattern_names_hidden_dir(asked) {
        skip_private_only
    } else {
        skip_private_and_hidden_dirs
    };
    let omitted_affects: fn(&str) -> bool = if listed.has_embeds {
        |_| true
    } else {
        is_go_build_input
    };
    Some(SettledAnswer {
        files: files.into_iter().collect(),
        folders: folders.into_iter().collect(),
        outputs,
        skip_ignored,
        omitted_affects,
    })
}

/// Whether a checkout path can affect `go list` when no package uses `//go:embed`: Go module /
/// workspace / vendor / PGO manifests and the exact source extensions recognized by `go/build`.
fn is_go_build_input(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    if matches!(
        name,
        "go.mod" | "go.sum" | "go.work" | "go.work.sum" | "default.pgo"
    ) || path == "vendor/modules.txt"
        || path.ends_with("/vendor/modules.txt")
    {
        return true;
    }
    let Some((_, ext)) = name.rsplit_once('.') else {
        return false;
    };
    matches!(
        ext,
        "go" | "c"
            | "cc"
            | "cpp"
            | "cxx"
            | "m"
            | "h"
            | "hh"
            | "hpp"
            | "hxx"
            | "f"
            | "F"
            | "for"
            | "f90"
            | "s"
            | "S"
            | "sx"
            | "swig"
            | "swigcxx"
            | "syso"
            | "pgo"
    )
}

fn skip_private_only(path: &str, is_folder: bool) -> bool {
    !is_folder && fastgate_base::forbidden(Path::new(path))
}

fn skip_private_and_hidden_dirs(path: &str, is_folder: bool) -> bool {
    skip_private_only(path, is_folder) || (is_folder && is_go_hidden_dir(path))
}

/// Go's recursive `...` search skips directories starting with `.` or `_`, or named `testdata`.
fn is_go_hidden_dir(path: &str) -> bool {
    path.split('/')
        .any(|part| part.starts_with('.') || part.starts_with('_') || part == "testdata")
}

/// Whether any package pattern argument to `go list` explicitly enters a `.`-, `_`-, or `testdata`
/// directory segment (excluding `.`, `..`, and `...`).
fn pattern_names_hidden_dir(asked: &ToolQuery) -> bool {
    asked
        .args
        .iter()
        .skip(1)
        .filter(|arg| !arg.starts_with('-'))
        .any(|pattern| {
            pattern.split(['/', '\\']).any(|part| {
                !matches!(part, "" | "." | ".." | "...")
                    && (part.starts_with('.') || part.starts_with('_') || part == "testdata")
            })
        })
}

/// Listed files of non-standard dependency packages compiled directly from `vendor/`.
fn vendored_files(listed: &Listed, vendor: Option<&Path>) -> Vec<PathBuf> {
    let Some(vendor_dir) = vendor.and_then(Path::parent) else {
        return Vec::new();
    };
    let canonical_vendor = fastgate_base::path::canonical(vendor_dir).ok();
    let mut files = Vec::new();
    for (dir, pkg_files) in &listed.foreign_packages {
        let in_vendor = dir.starts_with(vendor_dir)
            || canonical_vendor.as_deref().is_some_and(|cv| {
                fastgate_base::path::canonical(dir)
                    .ok()
                    .is_some_and(|cd| cd.starts_with(cv))
            });
        if in_vendor {
            files.extend(pkg_files.iter().cloned());
        }
    }
    files
}

/// The settings that `go env -json` printed, as a key holds them. Text that is not settings counts
/// whole.
fn counted_settings(printed: &str) -> String {
    let fact = Settings::read(printed).map(|settings| settings.fact().1);
    fact.unwrap_or_else(|_| printed.to_owned())
}

/// The folders of the person's own modules that the tests are built from, the folder of each of
/// their packages and the files that they are built from, with each module's `go.mod`. `beside`
/// are files that set how they build. Vendored code is built from the folder of the `vendor` list, which is then a
/// package of its own.
fn own(
    listed: &Listed,
    (vendor, beside): (Option<PathBuf>, Vec<PathBuf>),
    found: &mut PassInputs,
) -> Result<(), String> {
    let mut folders = BTreeSet::new();
    let mut packages: BTreeSet<PathBuf> = vendor
        .iter()
        .filter_map(|list| list.parent())
        .map(Path::to_owned)
        .collect();
    let mut files: BTreeSet<PathBuf> = vendor.iter().cloned().chain(beside).collect();
    let mut go_mods = BTreeSet::new();
    files.extend(vendored_files(listed, vendor.as_deref()));
    for package in &listed.assembly {
        files.extend(package.files());
    }
    for own in &listed.own {
        folders.insert(own.module.clone());
        packages.insert(own.dir.clone());
        if let Some(go_mod) = &own.go_mod {
            go_mods.insert(go_mod.clone());
        }
        files.extend(own.files.iter().cloned());
    }
    for go_mod in go_mods {
        files.extend(gomod::sum_beside(&go_mod));
        files.insert(go_mod);
    }
    if let Some(private) = files.iter().find(|path| fastgate_base::forbidden(path)) {
        let shown = private.display();
        return Err(format!("a package is built from the private file {shown}"));
    }
    if folders.is_empty() {
        return Err("`go list` named no package of this checkout".into());
    }
    let releases = listed
        .releases
        .iter()
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");
    found.facts.push(("modules".to_owned(), releases));
    found.folders = folders.into_iter().collect();
    found.packages = packages.into_iter().collect();
    found.files = files.into_iter().collect();
    Ok(())
}

#[cfg(test)]
mod tests;
