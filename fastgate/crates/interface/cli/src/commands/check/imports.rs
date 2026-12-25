//! The imports by which tests reach a file that doesn't count for them. The compiler's record says
//! it of a Rust test. Nobody asks a test tool of Python or of the web what it loaded, so an edit to
//! such a file leaves an old pass standing, and nothing else tells of it.
//!
//! This reads all code of a language, so only `fastgate check` does it, never the gate.

use fastgate_diag::{Diagnostic, codes::config::IMPORT_OUTSIDE};
use fastgate_workspace::boundary::Owners;
use fastgate_workspace::config::{Loaded, RunKind, SuiteTool};
use fastgate_workspace::imports::{Sources, Step, contents, js, python};
use fastgate_workspace::select::led_to;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Language {
    Python,
    Web,
}

impl Language {
    fn of(tool: &SuiteTool) -> Option<Self> {
        match tool {
            SuiteTool::Pytest { .. } => Some(Self::Python),
            SuiteTool::Vitest { .. } | SuiteTool::Jest | SuiteTool::Bun { .. } => Some(Self::Web),
            _ => None,
        }
    }

    fn reads(self) -> fn(&str) -> bool {
        match self {
            Self::Python => python::reads,
            Self::Web => js::reads,
        }
    }

    fn is_test(self, path: &str) -> bool {
        match self {
            Self::Python => python::is_test_file(path),
            Self::Web => js::is_test_file(path),
        }
    }
}

/// The groups of tests of each boundary, by the language of their tool.
type Groups<'l> = BTreeMap<Language, BTreeMap<&'l str, Vec<&'l str>>>;

/// One warning for each boundary and each one that its `uses` lacks.
pub(super) fn warnings(loaded: &Loaded, tracked: &[String]) -> Vec<Diagnostic> {
    let Ok(owners) = Owners::new(&loaded.project) else {
        return Vec::new();
    };
    let groups = groups(loaded).into_iter();
    let found =
        groups.flat_map(|(language, groups)| of(loaded, language, &groups, (tracked, &owners)));
    found.collect()
}

fn groups(loaded: &Loaded) -> Groups<'_> {
    let mut found = Groups::new();
    for (name, run) in &loaded.config.runs {
        let RunKind::Suite(suite) = &run.kind else {
            continue;
        };
        let target = loaded.project.target.get(name);
        let boundary = target.and_then(|target| target.value.boundary.as_ref());
        if let Some((language, boundary)) = Language::of(&suite.tool).zip(boundary) {
            let groups = found.entry(language).or_default();
            groups.entry(&boundary.value).or_default().push(name);
        }
    }
    found
}

fn of(
    loaded: &Loaded,
    language: Language,
    groups: &BTreeMap<&str, Vec<&str>>,
    (tracked, owners): (&[String], &Owners),
) -> Vec<Diagnostic> {
    let tests: BTreeMap<&str, BTreeSet<String>> = groups
        .keys()
        .map(|boundary| (*boundary, tests(language, boundary, (tracked, owners))))
        .collect();
    let Some(bytes) = contents(&loaded.root, tracked, language.reads()) else {
        let why = "the project has too much code to follow the imports of its tests, so \
                   nothing says whether a `uses` is missing";
        return vec![Diagnostic::warning(&IMPORT_OUTSIDE, why)];
    };
    let sources = Sources {
        files: tracked
            .iter()
            .map(|path| (path.clone(), bytes.get(path.as_str()).map(Vec::as_slice)))
            .collect(),
        tests: tests.values().flatten().cloned().collect(),
        ..Sources::default()
    };
    let reach = match language {
        Language::Python => python::scan(&sources),
        Language::Web => js::scan(&sources, false),
    };
    let mut told = Vec::new();
    for (boundary, names) in groups {
        let counted = counted(loaded, names, bytes.keys());
        let skips = |path: &str| loaded.project.fastignore.skips(Path::new(path), false);
        let mut left = reach.outward(&tests[boundary], |path| counted.contains(path));
        left.retain(|step| !skips(&step.to));
        if language == Language::Python {
            left.retain(|step| python::is_found(&sources, step));
        }
        told.extend(told_of(loaded, (boundary, names[0]), left, owners));
    }
    told
}

/// The test files of a boundary, by the names that the tools give them.
fn tests(
    language: Language,
    boundary: &str,
    (tracked, owners): (&[String], &Owners),
) -> BTreeSet<String> {
    let named = tracked.iter().filter(|path| language.is_test(path));
    let own = named.filter(|path| owners.owners(path).iter().any(|name| name == boundary));
    own.cloned().collect()
}

/// Those of `files` whose edit leads to one of the groups `names`.
fn counted<'a>(
    loaded: &Loaded,
    names: &[&str],
    files: impl Iterator<Item = &'a &'a str>,
) -> BTreeSet<String> {
    let names = names.iter().flat_map(|name| loaded.config.run_as(name));
    let files = files.map(|path| (*path).to_owned()).collect();
    led_to(&loaded.compiled, names, files).unwrap_or_default()
}

/// One warning for each boundary that `left` leads to, and one for all files without a boundary.
fn told_of(
    loaded: &Loaded,
    (boundary, group): (&str, &str),
    left: Vec<Step>,
    owners: &Owners,
) -> Vec<Diagnostic> {
    let mut beside: BTreeMap<Option<String>, Vec<Step>> = BTreeMap::new();
    for step in left {
        let owners = owners.owners(&step.to);
        // An own file that doesn't count is left out on purpose.
        if !owners.iter().any(|owner| owner == boundary) {
            let owner = owners.into_iter().next();
            beside.entry(owner).or_default().push(step);
        }
    }
    let place = loaded.spot(group).file;
    let warnings = beside.into_iter().map(|(owner, steps)| {
        let first = &steps[0];
        let (whose, line) = match owner {
            Some(owner) => (
                format!("a file of `{owner}`, which `{boundary}` doesn't use"),
                uses(loaded, boundary, &owner),
            ),
            None => ("which no boundary has".to_owned(), reads(&steps)),
        };
        Diagnostic::warning(
            &IMPORT_OUTSIDE,
            format!(
                "`{}:{}` imports `{}`, {whose}. An edit to it starts no test of `{boundary}`, and \
                 their old pass answers. {line} in {}",
                first.from,
                first.line,
                first.to,
                place.display()
            ),
        )
    });
    warnings.collect()
}

/// The whole line `uses`, with what stands there already.
fn uses(loaded: &Loaded, boundary: &str, more: &str) -> String {
    let own = loaded.project.boundary.get(boundary);
    let own = own.into_iter().flat_map(|own| &own.value.uses);
    let all: Vec<&str> = own.map(|name| name.value.as_str()).chain([more]).collect();
    format!("Write `uses: [{}]`", all.join(", "))
}

/// The folders of the files, because more of the same code is likely to follow.
fn reads(steps: &[Step]) -> String {
    let folder = |step: &Step| match step.to.rsplit_once('/') {
        Some((folder, _)) => format!("{folder}/**"),
        None => step.to.clone(),
    };
    let all: BTreeSet<String> = steps.iter().map(folder).collect();
    let all: Vec<String> = all.into_iter().collect();
    format!(
        "Give the code a boundary and name that one in `uses`, or add `reads: [{}]`",
        all.join(", ")
    )
}
