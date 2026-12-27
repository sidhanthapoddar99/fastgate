//! Which packages' tests can read a file that Go does not see them read.
//!
//! Go keys a saved test result by the files its own `os` package opened in the test program, and
//! checks them again only inside the module. So Go keeps a pass although its input broke when the
//! file was opened by a program the test started, by C code or a plug-in, by a direct system call,
//! or from outside the module. A package whose test program can do one of these is wide: it runs
//! again each time.

pub(crate) mod source;

use crate::listed::package::Package;
use source::Source;
use std::collections::{BTreeMap, BTreeSet};

impl Package {
    fn starts_programs(&self) -> bool {
        let starts = |import: &String| import == "os/exec" || import == "plugin";
        self.imports.iter().any(starts)
    }

    fn source(&self) -> &Source {
        self.source.get_or_init(|| {
            let files = self.names("GoFiles").iter().chain(self.names("CgoFiles"));
            Source::read(files.map(|file| self.dir.join(file)))
        })
    }

    /// How many folders below its module's root the tests run in.
    fn depth(&self) -> usize {
        let root = self.module.as_ref().map(|module| module.folder());
        root.and_then(|root| self.dir.strip_prefix(root).ok())
            .map_or(0, |below| below.components().count())
    }
}

/// The wide packages of one target, each with why.
pub(crate) struct Wide {
    reasons: BTreeMap<String, Reason>,
    /// Original packages matched by the command, including packages with no tests.
    pub(crate) selected: Vec<String>,
}

struct Reason {
    why: String,
    /// Whether its tests may read Go source that they are not built from: their code names a
    /// tool that can build or read source, or a path outside the module.
    reads_source: bool,
}

impl Wide {
    /// Reads what `go list` printed. An error means that no package is known to be safe.
    pub(crate) fn read(printed: &str) -> Result<Self, String> {
        let packages = Package::read(printed)?;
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
        let selected = packages
            .values()
            .filter(|p| !p.r#match.is_empty() && p.for_test.is_empty())
            .map(|p| p.import_path.clone())
            .collect();
        Ok(Self {
            reasons: wide,
            selected,
        })
    }

    /// Whether a later run might save time by listing the packages before it starts testing.
    pub(crate) fn mixed(&self) -> bool {
        !self.reasons.is_empty() && self.reasons.len() < self.selected.len()
    }

    /// Why the package's tests run again each time, when they do.
    pub(crate) fn why(&self, package: &str) -> Option<&str> {
        self.reasons.get(package).map(|reason| reason.why.as_str())
    }

    /// Whether the package's tests read no Go source but what they are built from.
    pub(crate) fn reads_no_other_source(&self, package: &str) -> bool {
        self.reasons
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
