//! What a pass of a Go target depends on beside the files of the checkout: the Go release, its
//! settings, the C compiler it calls, and the files that its packages are built from, because a
//! generated one can be in a folder that Git ignores. Whatever this cannot place is an error, so
//! the target runs fresh.

use crate::{goflags, wide::Module};
use fastgate_run::language::{Ask, Ignored, PassInputs, Settles, ToolQuery};
use fastgate_workspace::config::{Run, RunKind};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Settings that change no result: where Go keeps its files, and one that holds a new temporary
/// folder each time.
const WITHOUT: [&str; 5] = [
    "GOCACHE",
    "GOGCCFLAGS",
    "GOTELEMETRY",
    "GOTELEMETRYDIR",
    "GOTMPDIR",
];

/// Flags in `GOFLAGS` that name a file with other sources or other modules, which no key holds.
const ELSEWHERE: [&str; 2] = ["modfile", "overlay"];

/// The questions of Go's release and of its settings.
const VERSION: [&str; 1] = ["version"];
const SETTINGS: [&str; 2] = ["env", "-json"];

const FIELDS: &str = "-json=ImportPath,Name,Dir,Standard,Module,GoFiles,CgoFiles,CFiles,CXXFiles,\
MFiles,HFiles,FFiles,SFiles,SwigFiles,SwigCXXFiles,SysoFiles,EmbedFiles";

/// A package as `go list` prints it, with every list of the files that it is built from.
#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct Package {
    import_path: String,
    name: String,
    dir: PathBuf,
    standard: bool,
    module: Option<Module>,
    #[serde(flatten)]
    files: BTreeMap<String, serde_json::Value>,
}

/// What a pass of the Go target `run` depends on. `ask` runs Go in the target's environment.
pub(crate) fn inputs(root: &Path, run: &Run, ask: &Ask<'_>) -> Result<PassInputs, String> {
    let RunKind::Go(go) = &run.kind else {
        return Err("the target is not a Go target".into());
    };
    let cwd = run.cwd.as_deref().unwrap_or(root);
    let question = |program: &str, args: &[&str]| ask(&query(cwd, program, args));
    let mut list = vec!["list", "-deps", "-test", FIELDS];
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
    let mut facts = vec![("go".to_owned(), version?), settings.fact()];
    for compiler in settings.compilers() {
        let mut words = compiler.split_whitespace().chain(["--version"]);
        let program = words.next().unwrap_or_default();
        let told = question(program, &words.collect::<Vec<_>>());
        // Without one, Go builds no C code and says so.
        facts.push((compiler.to_owned(), told.unwrap_or_default()));
    }
    let mut found = PassInputs {
        facts,
        ignored: Ignored::OwnPackages,
        ..PassInputs::default()
    };
    own(&printed?, settings.vendor(), &mut found)?;
    Ok(found)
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

/// Go's settings, also those of its own settings file.
struct Settings(BTreeMap<String, String>);

impl Settings {
    fn read(printed: &str) -> Result<Self, String> {
        let settings: BTreeMap<String, String> = serde_json::from_str(printed)
            .map_err(|why| format!("`go env` printed something else than settings: {why}"))?;
        let settings = Self(settings);
        let flags = settings.get("GOFLAGS").as_bytes();
        match ELSEWHERE
            .iter()
            .find(|flag| goflags::last(flags, flag).is_some())
        {
            Some(flag) => Err(format!("`GOFLAGS` has `-{flag}`, whose file no key holds")),
            None => Ok(settings),
        }
    }

    fn get(&self, name: &str) -> &str {
        self.0.get(name).map_or("", String::as_str)
    }

    /// One setting a line, so a path of the checkout in one reads alike in every worktree.
    fn fact(&self) -> (String, String) {
        let kept = self.0.iter();
        let kept = kept.filter(|(name, _)| !WITHOUT.contains(&name.as_str()));
        let lines: Vec<_> = kept
            .map(|(name, value)| format!("{name}={value}"))
            .collect();
        ("go env".to_owned(), lines.join("\n"))
    }

    fn compilers(&self) -> impl Iterator<Item = &str> {
        let names = ["CC", "CXX"].into_iter();
        let names = names.filter(|_| self.get("CGO_ENABLED") == "1");
        names
            .map(|name| self.get(name))
            .filter(|name| !name.is_empty())
    }

    /// The list of the vendored modules, which Go checks them against. It lies beside the file
    /// that names the main modules.
    fn vendor(&self) -> Option<PathBuf> {
        let work = Some(self.get("GOWORK")).filter(|work| !matches!(*work, "" | "off"));
        let main = Path::new(work.unwrap_or_else(|| self.get("GOMOD")));
        Some(main.parent()?.join("vendor/modules.txt")).filter(|list| list.is_file())
    }
}

/// The folders of the person's own modules that the tests are built from, and the files of their
/// packages. A released module is known by its version and its sum, so its release is a fact.
fn own(printed: &str, vendor: Option<PathBuf>, found: &mut PassInputs) -> Result<(), String> {
    let mut folders = BTreeSet::new();
    let mut files: BTreeSet<PathBuf> = vendor.into_iter().collect();
    let mut releases = BTreeSet::new();
    for package in serde_json::Deserializer::from_str(printed).into_iter::<Package>() {
        let package = package
            .map_err(|why| format!("`go list` printed something else than packages: {why}"))?;
        let mine = match &package.module {
            None => !package.standard,
            Some(module) => module.own(),
        };
        // `p.test` is the program of package `p`. Go writes its source itself.
        let generated = package.name == "main" && package.import_path.ends_with(".test");
        if !mine || generated {
            releases.extend(package.module.iter().filter(|_| !mine).map(Module::release));
            continue;
        }
        let module = package.module.as_ref().map(Module::folder);
        folders.insert(module.unwrap_or(&package.dir).to_owned());
        for names in package.files.into_values() {
            let names: Vec<String> = serde_json::from_value(names)
                .map_err(|_| "`go list` gave a package's files in an unknown form")?;
            files.extend(names.into_iter().map(|name| package.dir.join(name)));
        }
    }
    if let Some(private) = files.iter().find(|path| fastgate_base::forbidden(path)) {
        let shown = private.display();
        return Err(format!("a package is built from the private file {shown}"));
    }
    if folders.is_empty() {
        return Err("`go list` named no package of this checkout".into());
    }
    let releases = releases.into_iter().collect::<Vec<_>>().join("\n");
    found.facts.push(("modules".to_owned(), releases));
    found.folders = folders.into_iter().collect();
    found.files = files.into_iter().collect();
    Ok(())
}

#[cfg(test)]
mod tests;
