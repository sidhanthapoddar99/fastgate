//! The cases of a run that an earlier target of the same run had judged already: the same case ID
//! from the same runner in the same folder. fastgate runs them all the same, because two targets
//! can differ in features, variables or services, so it only says how many there are.

use fastgate_workspace::config::{Run, RunKind, SuiteTool};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::mem::Discriminant;
use std::path::Path;

/// One target of a run, in the order the run took it.
pub(crate) struct Ran<'a> {
    pub target: &'a str,
    /// The IDs of the cases it judged in this run, or `None` when they were not kept.
    pub cases: Option<Vec<&'a str>>,
}

/// How many cases of each target an earlier one had judged. `None`: the IDs are not known.
pub(crate) type Found = BTreeMap<String, Option<usize>>;

/// What gives a case ID its meaning.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Runner<'a> {
    /// Two programs can give two tests one name, so only the same words are the same runner.
    Command(&'a [String]),
    Rust,
    Go,
    Suite(Discriminant<SuiteTool>),
}

type Place<'a> = (Runner<'a>, &'a Path);

/// The targets with a case that an earlier one had judged, or whose cases are not known.
pub(crate) fn count(runs: &BTreeMap<String, Run>, root: &Path, ran: &[Ran<'_>]) -> Found {
    let leaves: Vec<_> = ran
        .iter()
        .map(|ran| leaves(runs, root, ran.target))
        .collect();
    let mut users: HashMap<Place<'_>, usize> = HashMap::new();
    for (_, _, place) in leaves.iter().flatten() {
        *users.entry(*place).or_default() += 1;
    }
    let mut first: HashMap<(Place<'_>, &str), (usize, &str)> = HashMap::new();
    let mut unknown: HashSet<Place<'_>> = HashSet::new();
    let mut found = Found::new();
    for (at, (ran, mut leaves)) in ran.iter().zip(leaves).enumerate() {
        // Where no other target works, nothing can have been judged before.
        leaves.retain(|(_, _, place)| users[place] > 1);
        if leaves.is_empty() {
            continue;
        }
        let Some(cases) = &ran.cases else {
            unknown.extend(leaves.iter().map(|(_, _, place)| *place));
            found.insert(ran.target.to_owned(), None);
            continue;
        };
        let mut again = 0;
        for case in cases {
            let Some((place, id, part)) = leaves.iter().find_map(|leaf| own(leaf, case)) else {
                continue;
            };
            let here = (at, part);
            again += usize::from(*first.entry((place, id)).or_insert(here) != here);
        }
        let known = !leaves.iter().any(|(_, _, place)| unknown.contains(place));
        if again > 0 || !known {
            found.insert(ran.target.to_owned(), known.then_some(again));
        }
    }
    found
}

/// The name of a leaf when it is a part, whether it is one case as a whole, and where its cases
/// live.
type Leaf<'a> = (Option<&'a str>, bool, Place<'a>);

/// The place of a case, its ID there and its part, when it is one of the leaf's.
fn own<'a>(
    &(part, whole, place): &Leaf<'a>,
    case: &'a str,
) -> Option<(Place<'a>, &'a str, &'a str)> {
    let id = match part {
        Some(part) => case.strip_prefix(part)?.strip_prefix("::")?,
        None => case,
    };
    // A command without a report is one case, named after its target.
    Some((place, if whole { "" } else { id }, part.unwrap_or_default()))
}

/// Each leaf of a target.
fn leaves<'a>(runs: &'a BTreeMap<String, Run>, root: &'a Path, target: &str) -> Vec<Leaf<'a>> {
    let leaf = |name: &str, part: Option<&'a str>| {
        let run = runs.get(name)?;
        let folder = run.cwd.as_deref().unwrap_or(root);
        let (runner, folder) = match &run.kind {
            RunKind::Command { argv, .. } => (Runner::Command(argv), folder),
            RunKind::PerFile(files) => (Runner::Command(&files.argv), folder),
            RunKind::Rust(rust) => (Runner::Rust, rust.build.manifest_declared.as_path()),
            RunKind::Go(_) => (Runner::Go, folder),
            RunKind::Suite(suite) => (Runner::Suite(std::mem::discriminant(&suite.tool)), folder),
            RunKind::Parts(_) => return None,
        };
        let whole = matches!(run.kind, RunKind::Command { junit: false, .. });
        Some((part, whole, (runner, folder)))
    };
    match runs.get(target).map(|run| &run.kind) {
        Some(RunKind::Parts(parts)) => parts
            .iter()
            .filter_map(|part| leaf(part, Some(part)))
            .collect(),
        _ => leaf(target, None).into_iter().collect(),
    }
}

/// Writes the counts into a report: `overlap` in the `cases` of each target that has some, and in
/// the run's. It is null where the IDs are not known, and absent where nothing overlaps.
pub(crate) fn note(targets: &mut Value, cases: &mut Value, found: &Found) {
    for target in targets.as_array_mut().into_iter().flatten() {
        let count = target["name"].as_str().and_then(|name| found.get(name));
        set(&mut target["cases"], count.copied());
    }
    let sum = found.values().copied().sum::<Option<usize>>();
    set(cases, (!found.is_empty()).then_some(sum));
}

fn set(cases: &mut Value, count: Option<Option<usize>>) {
    if let Some(cases) = cases.as_object_mut() {
        match count {
            Some(count) => cases.insert("overlap".into(), json!(count)),
            None => cases.remove("overlap"),
        };
    }
}

/// `6 overlap`, from the case counts of a report.
pub(crate) fn text(cases: &Value) -> Option<String> {
    let count = cases["overlap"].as_u64().filter(|n| *n > 0)?;
    Some(format!(
        "{} overlap",
        super::model::human::count(count as usize)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_workspace::config::{Find, LoadOptions, Loaded, load, test_project};

    const WEB: &str = "language: typescript\npaths: ['web/**']\nroot: web\n\
        test:\n  here: {}\n  again: { env: { MODE: other } }\n\
        custom:\n  one: { type: test, run: [make, test] }\n  \
        two: { type: test, run: [make, test] }\n  \
        three: { type: test, run: [make, other] }\n";
    const ADMIN: &str = "language: typescript\npaths: ['admin/**']\nroot: admin\n\
        test: { elsewhere: {} }\n";
    /// One check with a part for each of the two folders.
    const BOTH: &str = "language: typescript\npaths: ['web/**', 'admin/**']\n\
        root: [web, admin]\ntest: { whole: {} }\n";

    fn loaded() -> (tempfile::TempDir, Loaded) {
        let dir = tempfile::tempdir().expect("temp");
        for folder in ["web", "admin"] {
            let folder = dir.path().join(folder);
            std::fs::create_dir(&folder).expect("folder");
            std::fs::write(folder.join("a.test.ts"), "").expect("test file");
        }
        let files = [
            ("languages/typescript.yaml", "tools: { test: bun }\n"),
            ("boundaries/web.yaml", WEB),
            ("boundaries/admin.yaml", ADMIN),
            ("boundaries/both.yaml", BOTH),
        ];
        test_project::write(dir.path(), &files);
        let find = Find::Upward(dir.path().to_owned());
        let loaded = load(&LoadOptions::files_only(find)).expect("loads");
        (dir, loaded)
    }

    fn found(ran: &[(&str, Option<&[&str]>)]) -> Vec<(String, Option<usize>)> {
        let (_dir, loaded) = loaded();
        let ran: Vec<_> = ran
            .iter()
            .map(|(target, cases)| Ran {
                target,
                cases: cases.map(<[&str]>::to_vec),
            })
            .collect();
        let found = count(&loaded.config.runs, &loaded.root, &ran);
        found.into_iter().collect()
    }

    fn some(target: &str, count: usize) -> (String, Option<usize>) {
        (target.into(), Some(count))
    }

    #[test]
    fn a_case_counts_again_only_with_the_same_id_runner_and_folder() {
        let cases: &[&str] = &["a.test.ts x", "a.test.ts y"];
        let first = ("web.here", Some(cases));
        assert_eq!(found(&[first]), []);
        assert_eq!(found(&[first, ("admin.elsewhere", Some(cases))]), []);
        let fewer: &[&str] = &["a.test.ts y", "a.test.ts z"];
        assert_eq!(
            found(&[first, ("web.again", Some(fewer))]),
            [some("web.again", 1)]
        );
    }

    #[test]
    fn a_part_shares_the_ids_of_the_same_tests_outside_its_parent() {
        let alone: &[&str] = &["a.test.ts x"];
        let inside: &[&str] = &["both.whole-web::a.test.ts x", "both.whole-web::a.test.ts y"];
        assert_eq!(
            found(&[("web.here", Some(alone)), ("both.whole", Some(inside))]),
            [some("both.whole", 1)]
        );
    }

    #[test]
    fn a_whole_command_is_the_same_case_only_with_the_same_words() {
        let ran = [
            ("web.one", Some(&["web.one"][..])),
            ("web.two", Some(&["web.two"])),
            ("web.three", Some(&["web.three"])),
        ];
        assert_eq!(found(&ran), [some("web.two", 1)]);
    }

    #[test]
    fn unknown_ids_make_the_counts_that_need_them_unknown_and_no_other() {
        let cases: &[&str] = &["a.test.ts x"];
        let ran = [
            ("web.here", None),
            ("web.again", Some(cases)),
            ("admin.elsewhere", Some(cases)),
        ];
        assert_eq!(
            found(&ran),
            [("web.again".into(), None), ("web.here".into(), None)]
        );
        assert_eq!(
            found(&[("web.here", None), ("admin.elsewhere", Some(cases))]),
            []
        );
    }

    #[test]
    fn a_report_names_the_overlap_only_where_there_is_some() {
        let row = |name: &str| json!({"name": name, "cases": {"selected": 2}});
        let mut targets = json!([row("a"), row("b"), {"name": "c", "cases": null}]);
        let mut cases = json!({"selected": 4, "overlap": 9});
        note(&mut targets, &mut cases, &Found::new());
        assert_eq!(cases, json!({"selected": 4}));
        note(&mut targets, &mut cases, &Found::from([some("b", 2)]));
        assert_eq!(targets[0]["cases"], json!({"selected": 2}));
        assert_eq!(targets[1]["cases"], json!({"selected": 2, "overlap": 2}));
        assert_eq!(text(&cases).as_deref(), Some("2 overlap"));
        let unknown = Found::from([some("a", 1), ("b".into(), None)]);
        note(&mut targets, &mut cases, &unknown);
        assert!(cases["overlap"].is_null() && cases.get("overlap").is_some());
        assert_eq!(text(&cases), None);
    }
}
