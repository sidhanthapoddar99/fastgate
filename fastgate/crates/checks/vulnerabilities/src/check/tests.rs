use super::*;
use crate::language::Language::{Npm, Rust};
use crate::list::{Source, When, refresh};
use crate::testing::{Osv, home, record};
use serde_json::json;

mod ci;

fn cargo_lock(packages: &[(&str, &str)]) -> String {
    let needs: Vec<_> = packages
        .iter()
        .map(|(name, _)| format!("\"{name}\""))
        .collect();
    let mut text = format!(
        "version = 4\n[[package]]\nname = \"app\"\nversion = \"0.0.0\"\ndependencies = [{}]\n",
        needs.join(", ")
    );
    for (name, version) in packages {
        text.push_str(&format!(
            "[[package]]\nname = \"{name}\"\nversion = \"{version}\"\n\
             source = \"registry+https://github.com/rust-lang/crates.io-index\"\n"
        ));
    }
    text
}

struct Project {
    root: tempfile::TempDir,
    files: Vec<String>,
}

impl Project {
    fn new(files: &[(&str, &str)]) -> Self {
        let root = tempfile::tempdir().expect("a folder");
        for (path, text) in files {
            let path = root.path().join(path);
            std::fs::create_dir_all(path.parent().expect("a folder")).expect("made");
            std::fs::write(path, text).expect("written");
        }
        let files = files.iter().map(|(path, _)| (*path).to_owned()).collect();
        Self { root, files }
    }

    fn check(&self, home: &Home) -> Checked {
        check(home, self.root.path(), &self.files, |_| false).expect("checked")
    }
}

/// The matches of the only lockfile, by package, first ID and fix.
fn found(checked: &Checked) -> Vec<(&str, &str, Option<&str>)> {
    let Outcome::Read { matches, .. } = &checked.lockfiles[0].outcome else {
        panic!("read: {:?}", checked.lockfiles)
    };
    (matches.iter())
        .map(|m| (m.package.as_str(), m.ids[0].as_str(), m.fixed.as_deref()))
        .collect()
}

#[test]
fn a_project_is_unknown_until_its_list_is_read_and_two_projects_share_the_list() {
    let (osv, (_keep, home)) = (Osv::new(), home());
    osv.put(Rust, record("GHSA-1", Rust, "web", "1.2.0", 1));
    let old = Project::new(&[("Cargo.lock", &cargo_lock(&[("web", "1.1.0")]))]);
    let new = Project::new(&[("sub/Cargo.lock", &cargo_lock(&[("web", "1.2.0")]))]);
    let first = old.check(&home);
    assert_eq!(first.lockfiles[0].outcome, Outcome::NoList);
    let source = Source::at(&osv.serve());
    refresh(&home, &source, &[], false, When::Now).expect("a refresh");
    assert_eq!(found(&old.check(&home)), [("web", "GHSA-1", Some("1.2.0"))]);
    assert_eq!(found(&new.check(&home)), []);
    assert_eq!(
        osv.asked().len(),
        1,
        "one list for both, and a check asks for nothing"
    );
}

#[test]
fn an_unchanged_lockfile_answers_from_what_is_kept_and_a_refresh_brings_it_up_to_date() {
    let (osv, (_keep, home)) = (Osv::new(), home());
    let source = Source::at(&osv.serve());
    osv.put(Rust, record("GHSA-1", Rust, "web", "1.2.0", 1));
    let project = Project::new(&[("Cargo.lock", &cargo_lock(&[("web", "1.1.0")]))]);
    project.check(&home);
    refresh(&home, &source, &[], false, When::Now).expect("a refresh");
    let first = project.check(&home);
    assert_eq!(found(&first).len(), 1);
    osv.put(Rust, record("GHSA-2", Rust, "web", "1.3.0", 2));
    refresh(&home, &source, &[], false, When::Now).expect("a refresh");
    // The refresh matched the kept packages itself.
    let bytes = std::fs::read(project.root.path().join("Cargo.lock")).expect("read");
    let content = fastgate_base::hex::encode(Sha256::digest(&bytes));
    let key = format!("cargo-{}-{content}", lockfile::READERS);
    let table = Table::open(&home).expect("a table");
    let generation = table.state(Rust).expect("read").expect("a list").generation;
    let kept = table.kept(&key, generation).expect("read").expect("kept");
    assert_eq!(kept.matches.expect("matched with this list").len(), 2);
    assert_eq!(found(&project.check(&home)).len(), 2);
}

#[test]
fn records_that_name_each_other_are_one_finding_with_the_severity_any_of_them_gives() {
    let (osv, (_keep, home)) = (Osv::new(), home());
    osv.put(Rust, record("GHSA-1", Rust, "web", "1.2.0", 1));
    let mut same = record("RUSTSEC-1", Rust, "web", "1.2.1", 1);
    same["aliases"] = json!(["CVE-1", "GHSA-1"]);
    same["database_specific"] = json!({});
    osv.put(Rust, same);
    let mut linked = record("RUSTSEC-2", Rust, "web", "1.5.0", 1);
    linked["aliases"] = json!(["GHSA-9"]);
    linked["database_specific"] = json!({});
    osv.put(Rust, linked);
    // It gives a severity and says that another version is affected.
    osv.put(Rust, record("GHSA-9", Rust, "web", "0.1.0", 1));
    let project = Project::new(&[("Cargo.lock", &cargo_lock(&[("web", "1.1.0")]))]);
    project.check(&home);
    refresh(&home, &Source::at(&osv.serve()), &[], false, When::Now).expect("a refresh");
    let checked = project.check(&home);
    let Outcome::Read {
        matches, packages, ..
    } = &checked.lockfiles[0].outcome
    else {
        panic!("read")
    };
    assert_eq!((*packages, matches.len()), (1, 2));
    let one = matches
        .iter()
        .find(|m| m.ids[0] == "GHSA-1")
        .expect("found");
    assert_eq!(one.ids, ["GHSA-1", "RUSTSEC-1", "CVE-1"]);
    assert_eq!(
        one.fixed.as_deref(),
        Some("1.2.1"),
        "the later fix ends both"
    );
    assert_eq!(one.severity, Some(Severity::High));
    let two = matches
        .iter()
        .find(|m| m.ids[0] == "RUSTSEC-2")
        .expect("found");
    assert_eq!(
        two.severity,
        Some(Severity::High),
        "from the record it names"
    );
}

#[test]
fn the_fix_ends_every_range_of_an_advisory_or_none_is_named() {
    let (osv, (_keep, home)) = (Osv::new(), home());
    let ranges = |ends: &[(&str, &str)]| {
        let one = |(kind, end): &(&str, &str)| json!({ "type": "SEMVER", "events": [{ "introduced": "0" }, { *kind: end }] });
        json!(ends.iter().map(one).collect::<Vec<_>>())
    };
    let mut two = record("GHSA-1", Rust, "web", "1.2.0", 1);
    two["affected"][0]["ranges"] = ranges(&[("fixed", "1.2.0"), ("fixed", "2.0.0")]);
    osv.put(Rust, two);
    let mut open = record("GHSA-2", Rust, "deep", "1.2.0", 1);
    open["affected"][0]["ranges"] = ranges(&[("fixed", "1.2.0"), ("last_affected", "3.0.0")]);
    osv.put(Rust, open);
    let lock = cargo_lock(&[("web", "1.0.0"), ("deep", "1.0.0")]);
    let project = Project::new(&[("Cargo.lock", &lock)]);
    project.check(&home);
    refresh(&home, &Source::at(&osv.serve()), &[], false, When::Now).expect("a refresh");
    let checked = project.check(&home);
    let expected = [("deep", "GHSA-2", None), ("web", "GHSA-1", Some("2.0.0"))];
    assert_eq!(found(&checked), expected);
}

#[test]
fn a_version_nobody_can_compare_is_uncertain_and_never_safe() {
    let (osv, (_keep, home)) = (Osv::new(), home());
    osv.put(Npm, record("GHSA-1", Npm, "web", "1.2.0", 1));
    let lock = r#"{ "lockfileVersion": 3, "packages": { "": {}, "node_modules/web": { "version": "1.x-odd" } } }"#;
    let project = Project::new(&[("package-lock.json", lock)]);
    project.check(&home);
    refresh(&home, &Source::at(&osv.serve()), &[], false, When::Now).expect("a refresh");
    let checked = project.check(&home);
    let Outcome::Read { matches, .. } = &checked.lockfiles[0].outcome else {
        panic!("read")
    };
    assert!(!matches[0].certain, "{matches:?}");
}

#[test]
fn what_cannot_be_read_is_named_beside_what_can() {
    let (osv, (_keep, home)) = (Osv::new(), home());
    osv.put(Rust, record("GHSA-1", Rust, "web", "1.2.0", 1));
    let project = Project::new(&[
        ("Cargo.lock", &cargo_lock(&[("web", "1.1.0")])),
        ("Cargo.toml", "[dependencies]\nweb = \"1\"\n"),
        ("broken/Cargo.lock", "<<<<<<< HEAD"),
        ("odd/bun.lockb", "x"),
        ("old/bun.lockb", "x"),
        ("tool/pyproject.toml", "[project]\ndependencies = [\"a\"]\n"),
    ]);
    let mut files = project.files.clone();
    files.push("gone/Cargo.lock".to_owned());
    project.check(&home);
    refresh(&home, &Source::at(&osv.serve()), &[Rust], false, When::Now).expect("a refresh");
    let left_out = |path: &str| path == "old/bun.lockb";
    let checked = check(&home, project.root.path(), &files, left_out).expect("checked");
    let seen: Vec<_> = (checked.lockfiles.iter())
        .map(|l| (l.path.as_str(), matches!(l.outcome, Outcome::Read { .. })))
        .collect();
    let expected = [
        ("Cargo.lock", true),
        ("broken/Cargo.lock", false),
        ("odd/bun.lockb", false),
    ];
    assert_eq!(checked.excluded, ["old/bun.lockb"]);
    assert_eq!(seen, expected);
    let alone = [("tool/pyproject.toml".to_owned(), Language::Python)];
    assert_eq!(checked.without_lockfile, alone);
}

#[test]
fn a_project_without_packages_makes_no_table() {
    let (_keep, home) = home();
    let project = Project::new(&[("src/main.c", "int main;")]);
    assert_eq!(project.check(&home), Checked::default());
    assert_eq!(Table::size(&home), 0);
}

#[test]
fn a_lockfile_in_a_folder_of_other_peoples_code_is_only_counted() {
    let (_folder, home) = home();
    let project = Project::new(&[("vendor/tool/Cargo.lock", "version = 4")]);
    let checked = project.check(&home);
    assert!(checked.lockfiles.is_empty() && checked.lists.is_empty());
    assert_eq!(checked.of_others, 1);
}
