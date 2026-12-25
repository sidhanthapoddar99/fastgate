//! The imports by which tests reach a file that doesn't count for them. The compiler's record says
//! it of a Rust test. Nobody asks a test tool of Python or of the web what it loaded, so an edit to
//! such a file leaves an old pass standing, and nothing else tells of it.
//!
//! This reads all code of a language, so only `fastgate check` does it, never the gate.

use fastgate_diag::{Diagnostic, codes::config::IMPORT_OUTSIDE};
use fastgate_workspace::boundary::Owners;
use fastgate_workspace::config::{Loaded, RunKind, SuiteTool};
use fastgate_workspace::imports::{Sources, Step, contents, js, python};
use fastgate_workspace::select::Routes;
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
    let routes = Routes::new(&loaded.compiled);
    let known = (tracked, &owners, &routes);
    let groups = groups(loaded).into_iter();
    let found = groups.flat_map(|(language, groups)| of(loaded, language, &groups, known));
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
    (tracked, owners, routes): (&[String], &Owners, &Routes<'_>),
) -> Vec<Diagnostic> {
    let mut tests = tests(language, tracked, owners);
    tests.retain(|boundary, _| groups.contains_key(boundary.as_str()));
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
    let entries: Vec<(&str, &[&str])> = groups
        .iter()
        .map(|(&boundary, names)| (boundary, names.as_slice()))
        .collect();
    let find_left = |&(boundary, names): &(&str, &[&str]), routes: &Routes<'_>| {
        let Some(tests) = tests.get(boundary) else {
            return Vec::new();
        };
        // Code imports data and styles too, so this asks for each file, not only for code.
        let runs: BTreeSet<_> = names
            .iter()
            .flat_map(|name| loaded.config.run_as(name))
            .collect();
        let counts = |path: &str| routes.lead(path, &runs).is_ok_and(|leads| leads);
        let skips = |path: &str| loaded.project.fastignore.skips(Path::new(path), false);
        let mut left = reach.outward(tests, counts);
        left.retain(|step| !skips(&step.to));
        left
    };
    let all_left: Vec<Vec<Step>> = if entries.len() <= 2 {
        entries.iter().map(|e| find_left(e, routes)).collect()
    } else {
        let threads = fastgate_base::threads::own_or_one().min(8).min(entries.len());
        fastgate_base::parallel::ordered(&entries, threads, |entry| {
            let local_routes = Routes::new(&loaded.compiled);
            find_left(entry, &local_routes)
        })
        .into_iter()
        .map(Option::unwrap_or_default)
        .collect()
    };
    let mut told = Vec::new();
    for ((boundary, names), mut left) in entries.into_iter().zip(all_left) {
        if language == Language::Python {
            left.retain(|step| python::is_found(&sources, step));
        }
        told.extend(told_of(loaded, (boundary, names[0]), left, owners));
    }
    told
}

/// The test files of each boundary, by the names that the tools give them.
fn tests(
    language: Language,
    tracked: &[String],
    owners: &Owners,
) -> BTreeMap<String, BTreeSet<String>> {
    let mut found = BTreeMap::<String, BTreeSet<String>>::new();
    for path in tracked.iter().filter(|path| language.is_test(path)) {
        for boundary in owners.owners(path) {
            found.entry(boundary).or_default().insert(path.clone());
        }
    }
    found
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
