use super::*;
use crate::language::Language::Rust;
use crate::list::{Source, When, refresh};
use crate::report::{Accept, Verdict};
use crate::severity::Severity;
use crate::testing::{Osv, home, record};
use fastgate_base::time::now_ms;

const LOCK: &str = "version = 4\n[[package]]\nname = \"web\"\nversion = \"1.0.0\"\n\
    source = \"registry+https://github.com/rust-lang/crates.io-index\"\n";

fn checkout() -> tempfile::TempDir {
    let root = tempfile::tempdir().expect("a folder");
    std::fs::write(root.path().join("Cargo.lock"), LOCK).expect("written");
    root
}

fn checks(home: &Home, root: &Path, policy: &Policy, now: u64) {
    let files = ["Cargo.lock".to_owned()];
    let checked = check::check(home, root, &files, |_| false).expect("checked");
    note(
        home,
        root,
        || Some("demo".to_owned()),
        &checked,
        policy,
        now,
    );
}

fn seen(home: &Home, today: &str) -> Vec<Seen> {
    projects(home, Every(1), now_ms(), today)
        .expect("read")
        .projects
}

#[test]
fn a_new_list_changes_a_projects_answer_without_its_lockfile() {
    let (osv, (_keep, home)) = (Osv::new(), home());
    assert!(seen(&home, "2026-12-22").is_empty());
    assert_eq!(Table::size(&home), 0, "a look makes no table");
    let root = checkout();
    let policy = Policy {
        fail_on: Some(Severity::High),
        accept: vec![Accept {
            id: "GHSA-2".to_owned(),
            package: None,
            reason: "a test".to_owned(),
            until: "2027-01-01".to_owned(),
            over: false,
        }],
        ..Policy::default()
    };
    let now = now_ms();
    checks(&home, root.path(), &policy, now);
    assert_eq!(
        seen(&home, "2026-12-22")[0].report.verdict,
        Verdict::Unknown
    );
    std::fs::remove_file(root.path().join("Cargo.lock")).expect("removed");
    let source = Source::at(&osv.serve());
    let read = || refresh(&home, &source, &[], false, When::Now).expect("a refresh");
    osv.put(Rust, record("GHSA-0", Rust, "other", "1.2.0", 1));
    read();
    assert_eq!(seen(&home, "2026-12-22")[0].report.verdict, Verdict::Passed);
    osv.put(Rust, record("GHSA-2", Rust, "web", "1.2.0", 2));
    read();
    assert_eq!(seen(&home, "2026-12-22")[0].report.verdict, Verdict::Passed);
    let over = seen(&home, "2027-01-01");
    assert_eq!(
        over[0].report.verdict,
        Verdict::Red,
        "it is accepted no more"
    );
    assert_eq!(
        (over[0].project.as_str(), over[0].checked_ms),
        ("demo", now)
    );
}

#[test]
fn a_project_is_noted_again_after_a_change_or_an_hour_and_its_newest_checkout_counts() {
    let (_keep, home) = home();
    let (first, second) = (checkout(), checkout());
    let policy = Policy::default();
    let at = |root: &tempfile::TempDir, now| checks(&home, root.path(), &policy, now);
    let newest = || {
        let seen = seen(&home, "2026-12-22");
        assert_eq!(seen.len(), 1);
        (seen[0].root.clone(), seen[0].checked_ms)
    };
    at(&first, 1);
    at(&first, AGAIN_MS);
    assert_eq!(newest(), (first.path().to_owned(), 1), "unchanged");
    at(&first, AGAIN_MS + 1);
    assert_eq!(newest().1, AGAIN_MS + 1);
    at(&second, AGAIN_MS + 2);
    assert_eq!(newest().0, second.path());
    let gone = second.path().to_owned();
    drop(second);
    assert_eq!(newest().0, first.path(), "{} is gone", gone.display());
    // Without a lockfile there is nothing to say of it.
    let none = Checked::default();
    note(&home, first.path(), || None, &none, &policy, AGAIN_MS + 3);
    assert!(seen(&home, "2026-12-22").is_empty());
}
