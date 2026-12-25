//! The JavaScript and TypeScript rules, for Vitest, Jest and Bun.
//!
//! - Every text that resolves to a code file: a relative path, a path from the package or the
//!   root, an alias of a tsconfig, an entry of a package of the workspace. One rule so covers
//!   `import`, `require`, `vi.mock`, `new URL(...)` and workers. `import type` leaves no code.
//! - An import that leads nowhere known, and one of a computed name, reach everything.
//! - A test that walks through folders reaches everything.
//! - A test that starts a program reaches all code of its package and of the workspace packages
//!   that one depends on.
//! - A package whose entry is a build output: all its code, and the output itself.
//! - Configs of the test tool above a test, and every file in a `__mocks__` folder.

use super::graph::{Graph, Reach, Why};
use super::{Paths, Sources, file_name, folder, upward, within};
use packages::{ENDINGS, Packages};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

mod files;
mod packages;
mod text;
mod waves;

const TEST_FOLDERS: [&str; 9] = [
    "test",
    "tests",
    "__tests__",
    "spec",
    "specs",
    "e2e",
    "fixtures",
    "__fixtures__",
    "__mocks__",
];

/// The files that say which released packages a script gets, by their names.
pub const PACKAGES: [&str; 8] = [
    "package.json",
    "bun.lock",
    "bun.lockb",
    "pnpm-lock.yaml",
    "package-lock.json",
    "yarn.lock",
    "tsconfig.json",
    "bunfig.toml",
];

/// Whether the scan needs the bytes of this file.
pub fn reads(path: &str) -> bool {
    let name = file_name(path);
    let config = name.ends_with(".json")
        && ["tsconfig", "jsconfig"]
            .iter()
            .any(|start| name.starts_with(start));
    // Another tsconfig can take its paths from a file with any name, such as `base.json`.
    let base = name == "base.json" || path.contains("tsconfig") && name.ends_with(".json");
    is_code(path) || config || base || name == "package.json" || name == "bunfig.toml"
}

pub(super) fn is_code(path: &str) -> bool {
    ENDINGS
        .iter()
        .any(|end| *end != ".json" && path.ends_with(end))
}

/// A file that gives a test tool its settings.
pub(super) fn is_config(path: &str) -> bool {
    let names = [
        "vitest.config",
        "vite.config",
        "jest.config",
        "babel.config",
        "vitest.workspace",
        "vitest.projects",
    ];
    let stem = |name| {
        file_name(path)
            .strip_prefix(name)
            .is_some_and(|end| ENDINGS.contains(&end))
    };
    ["bunfig.toml", "package.json"].contains(&file_name(path)) || names.into_iter().any(stem)
}

/// `told` says that the tool reports the modules each test loaded, as Vitest 5.1 can, and that a
/// module it reports and the scan does not name joins the test's key. Then an import in the
/// project's own code that no rule resolves is left to that report. The report knows nothing of a
/// program that a test starts, so there the rules for whole packages must be enough.
pub fn scan(sources: &Sources<'_>, told: bool) -> Reach {
    let paths = Paths::new(sources);
    let configs = configs(sources, &paths);
    let packages = Packages::new(sources, &paths, &configs);
    let mut graph = Graph::new(paths.names.len());
    let side = super::test_side(sources, &TEST_FOLDERS);
    let groups = groups(sources, &paths, &packages, &side, &mut graph);
    let strict = |at: &usize| {
        let path = &paths.names[*at];
        !told || configs.contains(at) || sources.tests.contains(path) || within(path, &TEST_FOLDERS)
    };
    let strict = (0..paths.names.len()).filter(strict).collect();
    let scan = Scan {
        paths,
        packages,
        groups,
        strict,
        side,
        configs,
    };
    let mocks = sources
        .files
        .keys()
        .filter(|path| path.contains("__mocks__/"))
        .cloned();
    let always: BTreeSet<String> = sources.always.iter().cloned().chain(mocks).collect();
    let starts = sources.tests.iter().chain(&always);
    let starts: Vec<usize> = starts.filter_map(|path| scan.paths.at(path)).collect();
    waves::follow(&scan, sources, starts, &mut graph);
    let code = scan.paths.names.iter().map(|path| is_code(path)).collect();
    Reach::new(&always, &sources.tests, scan.paths, graph, code)
}

/// The configs that some test is set up by, and the files that the caller says all tests load.
fn configs(sources: &Sources<'_>, paths: &Paths) -> BTreeSet<usize> {
    let mut configs: BTreeSet<usize> = sources
        .always
        .iter()
        .filter_map(|path| paths.at(path))
        .collect();
    let above: BTreeSet<&str> = sources
        .tests
        .iter()
        .flat_map(|test| upward(folder(test)))
        .collect();
    let config = |path: &str| is_config(path) && above.contains(folder(path));
    configs.extend((0..paths.names.len()).filter(|at| config(&paths.names[*at])));
    configs
}

/// For each package, a node for the code a build takes and one for all that its programs can run.
fn groups(
    sources: &Sources<'_>,
    paths: &Paths,
    packages: &Packages,
    side: &BTreeSet<String>,
    graph: &mut Graph,
) -> Vec<(usize, usize)> {
    let mut groups = Vec::new();
    for package in &packages.all {
        let shown = if package.folder.is_empty() {
            "the root package"
        } else {
            &package.folder
        };
        let code = graph.group(format!("the code of {shown}"));
        groups.push((code, graph.group(format!("the programs of {shown}"))));
    }
    for (at, path) in paths.names.iter().enumerate() {
        if let Some(own) = packages
            .of(path)
            .filter(|_| is_code(path) && !sources.tests.contains(path))
        {
            let (code, programs) = groups[own];
            let group = if side.contains(path) { programs } else { code };
            graph.edge(group, at, 0, Why::Builds);
        }
    }
    for (at, (_, programs)) in groups.iter().enumerate() {
        for need in packages::closure(packages, at) {
            graph.edge(*programs, groups[need].0, 0, Why::Starts);
        }
    }
    groups
}

struct Scan {
    paths: Paths,
    packages: Packages,
    groups: Vec<(usize, usize)>,
    side: BTreeSet<String>,
    /// The files where an import that leads nowhere reaches everything.
    strict: BTreeSet<usize>,
    configs: BTreeSet<usize>,
}

impl Scan {
    /// Collects the outgoing edges of one node when bytes are pre-loaded (thread-safe).
    fn look_preloaded(
        &self,
        files: &BTreeMap<String, Option<&[u8]>>,
        tests: &BTreeSet<String>,
        at: usize,
    ) -> files::NodeOut {
        let Some(path) = self.paths.names.get(at) else {
            return files::NodeOut::default();
        };
        self.look_with(at, path, tests.contains(path), |p| {
            files.get(p).and_then(|opt| *opt).map(Cow::Borrowed)
        })
    }

    /// Collects the outgoing edges of one node, reading lazily when needed.
    fn look(&self, sources: &Sources<'_>, at: usize) -> files::NodeOut {
        let Some(path) = self.paths.names.get(at) else {
            return files::NodeOut::default();
        };
        self.look_with(at, path, sources.tests.contains(path), |p| sources.bytes(p))
    }

    fn look_with<'b>(
        &self,
        at: usize,
        path: &str,
        test: bool,
        read: impl FnOnce(&str) -> Option<Cow<'b, [u8]>>,
    ) -> files::NodeOut {
        let mut out = files::NodeOut::default();
        if file_name(path) == "package.json" {
            self.jest(at, &mut out);
        } else if is_code(path) || self.configs.contains(&at) {
            match read(path) {
                // A declaration file leaves no code.
                Some(_) if path.ends_with(".d.ts") => {}
                Some(bytes) => {
                    let text = String::from_utf8_lossy(&bytes);
                    let clean = text::without_types(&text);
                    self.file(at, &clean, test, &mut out);
                }
                None if is_code(path) => out.widen(0, "the file was not read"),
                None => {}
            }
        }
        if test {
            let above: BTreeSet<&str> = upward(folder(path)).collect();
            for config in &self.configs {
                if above.contains(folder(&self.paths.names[*config])) {
                    out.edge(*config, 0, Why::Setup);
                }
            }
        }
        out
    }
}

/// The endings of a code file that a test tool runs.
const CODE: [&str; 8] = [".js", ".jsx", ".ts", ".tsx", ".mjs", ".cjs", ".mts", ".cts"];

/// Whether a path is named as Vitest and Jest name a test file by default: `.test.` or `.spec.`
/// before a code ending, or any code file in a `__tests__` folder.
pub fn is_test_file(path: &str) -> bool {
    let Some(stem) = CODE.iter().find_map(|end| path.strip_suffix(end)) else {
        return false;
    };
    let name = stem.rsplit('/').next().unwrap_or(stem);
    let marked = [".test", ".spec"].iter().any(|mark| name.ends_with(mark));
    marked || path.split('/').any(|part| part == "__tests__")
}

/// Bun also discovers dash-separated names. Jest can discover a file named test or spec.
pub(super) fn test_variant(path: &str) -> bool {
    let name = file_name(path);
    CODE.iter()
        .filter_map(|end| name.strip_suffix(end))
        .any(|stem| stem.ends_with("test") || stem.ends_with("spec") || path.contains("__tests__/"))
}
