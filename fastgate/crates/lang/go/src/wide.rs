//! Which packages' tests can read a file that Go does not see them read.
//!
//! Go keys a saved test result by the files its own `os` package opened in the test program, and
//! checks them again only inside the module. So Go keeps a pass although its input broke when the
//! file was opened by a program the test started, by C code or a plug-in, by a direct system call,
//! or from outside the module. A package whose test program can do one of these is wide: it runs
//! again each time.

mod source;

use serde::Deserialize;
use source::Source;
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const FIELDS: &str = "-json=ImportPath,Name,Dir,Standard,Module,Imports,CgoFiles,SwigFiles,\
SwigCXXFiles,GoFiles,TestImports,XTestImports";

/// The question whose answer [`Wide::read`] takes: every package that the test programs of
/// `packages` are built from.
pub(crate) fn question(packages: &[String]) -> Vec<String> {
    ["go", "list", "-deps", "-test", FIELDS]
        .map(str::to_owned)
        .into_iter()
        .chain(packages.iter().cloned())
        .collect()
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct Package {
    import_path: String,
    name: String,
    dir: PathBuf,
    standard: bool,
    module: Option<Module>,
    imports: Vec<String>,
    test_imports: Vec<String>,
    #[serde(rename = "XTestImports")]
    x_test_imports: Vec<String>,
    cgo_files: Vec<String>,
    swig_files: Vec<String>,
    #[serde(rename = "SwigCXXFiles")]
    swig_cxx_files: Vec<String>,
    /// With the test files, where the package was built for its own tests.
    go_files: Vec<String>,
    #[serde(skip)]
    source: OnceCell<Source>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
pub(crate) struct Module {
    path: String,
    main: bool,
    dir: PathBuf,
    /// The module's own file of settings, empty where Go read none.
    go_mod: PathBuf,
    version: String,
    sum: String,
    replace: Option<Box<Module>>,
}

impl Module {
    /// Whether the code is the person's own, so it can change: a module of the workspace, or one
    /// that a local folder replaces.
    pub(crate) fn own(&self) -> bool {
        let local = |by: &Module| by.version.is_empty();
        self.main || self.replace.as_deref().is_some_and(local)
    }

    /// The release that Go chose. A `go.work`, or another module that it names, can raise or
    /// replace it while this module's own `go.mod` stays as it is.
    pub(crate) fn release(&self) -> String {
        let name = |module: &Module| format!("{}@{}", module.path, module.version);
        let by = self.replace.as_deref().map(name);
        [Some(name(self)), by]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" => ")
    }

    /// An unreplaced release with the checksum Go obtained for its archive.
    pub(crate) fn pinned(&self) -> Option<(&str, &str, &str)> {
        if self.main || self.replace.is_some() || self.version.is_empty() {
            return None;
        }
        let hash = self.sum.strip_prefix("h1:")?.strip_suffix('=')?;
        (hash.len() == 43
            && hash
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"+/".contains(&b)))
        .then_some((&self.path, &self.version, &self.sum))
    }

    pub(crate) fn folder(&self) -> &Path {
        &self.dir
    }

    /// The `go.mod` that Go read for the module, which sets the language version and the runtime
    /// settings its code builds with.
    pub(crate) fn go_mod(&self) -> Option<&Path> {
        Some(self.go_mod.as_path()).filter(|path| !path.as_os_str().is_empty())
    }
}

impl Package {
    /// Whether the code is the person's own, or of no module, so it is read for what it does.
    fn own(&self) -> bool {
        match &self.module {
            None => !self.standard,
            Some(module) => module.own(),
        }
    }

    fn calls_c(&self) -> bool {
        !(self.cgo_files.is_empty() && self.swig_files.is_empty() && self.swig_cxx_files.is_empty())
    }

    fn starts_programs(&self) -> bool {
        let starts = |import: &String| import == "os/exec" || import == "plugin";
        self.imports.iter().any(starts)
    }

    fn source(&self) -> &Source {
        self.source.get_or_init(|| {
            let files = self.go_files.iter().chain(&self.cgo_files);
            Source::read(files.map(|file| self.dir.join(file)))
        })
    }

    /// How many folders below its module's root the tests run in.
    fn depth(&self) -> usize {
        let root = self.module.as_ref().map(|module| &module.dir);
        root.and_then(|root| self.dir.strip_prefix(root).ok())
            .map_or(0, |below| below.components().count())
    }
}

/// The wide packages of one target, each with why.
pub(crate) struct Wide(BTreeMap<String, Reason>);

struct Reason {
    why: String,
    /// Whether its tests may read Go source that they are not built from: their code names a
    /// tool that can build or read source, or a path outside the module.
    reads_source: bool,
}

impl Wide {
    /// Reads what `go list` printed. An error means that no package is known to be safe.
    pub(crate) fn read(printed: &str) -> Result<Self, String> {
        let packages = serde_json::Deserializer::from_str(printed)
            .into_iter::<Package>()
            .collect::<Result<Vec<_>, _>>()
            .map_err(|why| format!("`go list` printed something else than packages: {why}"))?;
        let packages: BTreeMap<&str, &Package> = packages
            .iter()
            .map(|package| (package.import_path.as_str(), package))
            .collect();
        let mut wide = BTreeMap::new();
        for (path, program) in &packages {
            // `p.test` is the program of package `p`. Its main package is generated.
            let Some(tested) = path.strip_suffix(".test") else {
                continue;
            };
            let Some(package) = packages.get(tested).filter(|_| program.name == "main") else {
                continue;
            };
            if let Some(why) = reason(program, package, &packages)? {
                wide.insert(tested.to_owned(), why);
            }
        }
        Ok(Self(wide))
    }

    /// Why the package's tests run again each time, when they do.
    pub(crate) fn why(&self, package: &str) -> Option<&str> {
        self.0.get(package).map(|reason| reason.why.as_str())
    }

    /// Whether the package's tests read no Go source but what they are built from.
    pub(crate) fn reads_no_other_source(&self, package: &str) -> bool {
        self.0
            .get(package)
            .is_none_or(|reason| !reason.reads_source)
    }
}

/// Why Go may not see all that the test program of `tested` reads.
fn reason(
    program: &Package,
    tested: &Package,
    packages: &BTreeMap<&str, &Package>,
) -> Result<Option<Reason>, String> {
    let (mut found, mut reads_source) = (None, false);
    let mut seen = BTreeSet::new();
    let mut left = vec![program.import_path.as_str()];
    let depth = tested.depth();
    while let Some(path) = left.pop() {
        if !seen.insert(path) || path == "C" {
            continue;
        }
        let Some(package) = packages.get(path) else {
            return Err(format!("`go list` named {path} and did not describe it"));
        };
        if package.standard {
            continue;
        }
        if package.import_path != program.import_path {
            let why = || itself(package, depth).map(|why| format!("{path} {why}"));
            found = found.or_else(why);
            let source = package.own().then(|| package.source());
            reads_source |= source.is_some_and(|source| source.build_tool || source.up > depth);
        }
        left.extend(package.imports.iter().map(String::as_str));
    }
    let why = found.or_else(|| helper(tested, packages));
    Ok(why.map(|why| Reason { why, reads_source }))
}

/// What `package` does that Go does not see, in tests that run `depth` folders below their
/// module's root.
fn itself(package: &Package, depth: usize) -> Option<String> {
    if package.calls_c() {
        return Some("calls C code".into());
    }
    if !package.own() {
        // Many libraries can start a program for a case that no test reaches, so only the ones
        // that test code asks for count, below.
        return None;
    }
    if package.starts_programs() {
        return Some("can start other programs".into());
    }
    let source = package.source();
    if let Some(call) = source.call {
        return Some(format!("names `{call}`"));
    }
    (source.up > depth).then(|| "names a path outside the module".into())
}

/// A library that test code imports itself and that starts programs: a test helper, such as one
/// that runs scripts.
fn helper(tested: &Package, packages: &BTreeMap<&str, &Package>) -> Option<String> {
    let imports = tested.test_imports.iter().chain(&tested.x_test_imports);
    imports
        .filter_map(|path| packages.get(path.as_str()))
        .find(|package| !package.standard && !package.own() && package.starts_programs())
        .map(|package| {
            format!(
                "its tests import {}, which can start other programs",
                package.import_path
            )
        })
}

#[cfg(test)]
mod tests;
