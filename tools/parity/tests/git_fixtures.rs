//! Check 4: small git repositories built for one case each, read by fast-gate's git crate and by
//! Studio's own selection, including a project below the git root and a calling hook's GIT_DIR.

use fast_gate_parity::compare::{Report, case};
use fast_gate_parity::studio::{
    Studio, in_child, isolated, isolated_fast_gate, read_only_git, test_binary_child,
};
use fast_gate_parity::{oracle, side};
use fast_gate_select::{Changes, Outcome, Why};
use std::fs;
use std::path::Path;

/// git in a fixture repo as an isolated child, so neither the machine's config nor a calling hook's
/// GIT_DIR can reach a fixture.
fn fixture_git(dir: &Path, args: &[&str]) {
    let out = isolated("git", dir)
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=fixture",
            "-c",
            "user.email=fixture@example.invalid",
        ])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "fixture Git command exited {:?}",
        out.status.code()
    );
}

#[test]
fn every_child_inherits_nothing_from_the_caller() {
    let tmp = tempfile::tempdir().expect("a temporary folder");
    let out = isolated("env", tmp.path()).output().expect("env runs");
    let mut names: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.split_once('=').map(|(k, _)| k.to_string()))
        .collect();
    names.sort();
    assert_eq!(
        names,
        ["GIT_CONFIG_GLOBAL", "GIT_CONFIG_NOSYSTEM", "HOME", "PATH"]
    );
}

/// A child that runs fast-gate's code gets only a fixture runtime of its own on top, inside its own
/// home, because a test build of fast-gate refuses to start scratch without one.
#[test]
fn a_fast_gate_child_gets_only_a_fixture_runtime_of_its_own() {
    let tmp = tempfile::tempdir().expect("a temporary folder");
    let out = isolated_fast_gate("env", tmp.path())
        .output()
        .expect("env runs");
    let mut set: Vec<(String, String)> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            l.split_once('=')
                .map(|(k, v)| (k.to_string(), v.to_string()))
        })
        .collect();
    set.sort();
    let names: Vec<&str> = set.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(
        names,
        [
            "FG_TEST_RUNTIME",
            "GIT_CONFIG_GLOBAL",
            "GIT_CONFIG_NOSYSTEM",
            "HOME",
            "PATH"
        ]
    );
    assert_eq!(set[0].1, tmp.path().join("runtime").to_string_lossy());
}

fn write(dir: &Path, path: &str) {
    let file = dir.join(path);
    fs::create_dir_all(file.parent().expect("a parent")).expect("folders");
    fs::write(file, format!("{path}\n")).expect("a file");
}

const START: &[&str] = &[
    ".gitignore",
    "README.md",
    "apps/document-service/src/a.rs",
    "apps/platform-api/app.py",
    "apps/web-admin/src/b.ts",
];

/// A repo under `root/<sub>` with START committed on `main`, and HEAD on branch `work`.
fn fixture(root: &Path) {
    fs::create_dir_all(root).expect("the fixture folder");
    fixture_git(root, &["init", "-q"]);
    for f in START {
        write(root, f);
    }
    fs::write(root.join(".gitignore"), "*.log\n").expect(".gitignore");
    fixture_git(root, &["add", "-A"]);
    fixture_git(root, &["commit", "-q", "-m", "start"]);
    fixture_git(root, &["checkout", "-q", "-b", "work"]);
}

fn commit_all(dir: &Path) {
    fixture_git(dir, &["add", "-A"]);
    fixture_git(dir, &["commit", "-q", "-m", "change"]);
}

#[test]
fn check_4_git_fixtures() {
    in_child("check_4_git_fixtures", check_4_git_fixtures_body);
}

/// How a scenario changes the fixture after its first commit.
type Setup = fn(&Path);
/// For a scenario that selects nothing, the outcome and the exit a run takes.
type Empty = Option<(Outcome, Option<u8>)>;

/// Each git fixture scenario: its name, its setup, and what an empty plan must be.
fn scenarios() -> Vec<(&'static str, Setup, Empty)> {
    vec![
        (
            "a clean tree",
            |_| {},
            Some((Outcome::NothingChanged, Some(3))),
        ),
        (
            "a rename across owners",
            |d| {
                fs::create_dir_all(d.join("apps/web-admin/src")).expect("a folder");
                fixture_git(
                    d,
                    &[
                        "mv",
                        "apps/document-service/src/a.rs",
                        "apps/web-admin/src/a.rs",
                    ],
                );
                commit_all(d);
            },
            None,
        ),
        (
            "a deletion, unstaged",
            |d| fs::remove_file(d.join("apps/platform-api/app.py")).expect("rm"),
            None,
        ),
        (
            "only ignored untracked files",
            |d| {
                write(d, "debug.log");
                write(d, "Binary/setup.exe");
                write(d, "ISSetupFile/x/y.bin");
            },
            Some((Outcome::NothingChanged, Some(3))),
        ),
        (
            "ignored untracked files beside a real change",
            |d| {
                write(d, "debug.log");
                write(d, "Binary/setup.exe");
                write(d, "apps/web-admin/src/new.ts");
            },
            None,
        ),
        (
            "only documentation",
            |d| {
                write(d, "docs/guide.md");
                write(d, "apps/web-admin/README.md");
            },
            Some((Outcome::AllIgnored, Some(0))),
        ),
    ]
}

fn check_4_git_fixtures_body() {
    let studio = Studio::locate();
    let compiled = side::load(&studio.root);
    let mut report = Report::new("4-git-fixtures", &studio);
    for (name, setup, expected) in scenarios() {
        let tmp = tempfile::tempdir().expect("a temporary folder");
        let dir = tmp.path().join("repo");
        fixture(&dir);
        setup(&dir);
        let (oracle_answer, oracle_paths) = oracle::run_repo(&studio.root, &dir, "main");
        let repo = fast_gate_git::Repo::open(&dir).expect("the fixture is a repo");
        let changed = repo
            .changed("main", |p| compiled.ignores_untracked(p))
            .expect("changed paths");
        assert_eq!(
            changed.paths, oracle_paths,
            "{name}: both tools count the same paths"
        );
        let c = case(name, changed.paths);
        let (answer, plan) = side::answer(&compiled, &c.changes);
        if let Some((outcome, exit)) = expected {
            assert_eq!(plan.outcome, outcome, "{name}");
            assert_eq!(
                plan.outcome.run_exit(),
                exit,
                "{name}: the exit a run takes"
            );
        }
        report.add(&c, &oracle_answer, &answer, &plan);
    }
    report.assert_passes();
}

#[test]
fn check_4_a_project_below_the_git_root() {
    in_child(
        "check_4_a_project_below_the_git_root",
        check_4_a_project_below_the_git_root_body,
    );
}

/// Check 4 run as a git hook runs it, with GIT_DIR naming another repository. fast-gate's side
/// stops on a foreign GIT_DIR, so it passes only when it runs in an isolated child.
#[test]
fn check_4_passes_under_a_calling_hooks_git_dir() {
    if std::env::var_os(fast_gate_parity::studio::CHILD).is_some() {
        return;
    }
    let tmp = tempfile::tempdir().expect("a temporary folder");
    let other = tmp.path().join("other");
    fs::create_dir_all(&other).expect("a folder");
    fixture_git(&other, &["init", "-q"]);
    let out = test_binary_child(tmp.path())
        .env("GIT_DIR", other.join(".git"))
        .args([
            "check_4_a_project_below_the_git_root",
            "--exact",
            "--test-threads=1",
        ])
        .output()
        .expect("the test binary runs");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("1 passed"),
        "the calling-hook fixture child did not pass (exit {:?})",
        out.status.code()
    );
}

fn check_4_a_project_below_the_git_root_body() {
    let studio = Studio::locate();
    let compiled = side::load(&studio.root);
    let tmp = tempfile::tempdir().expect("a temporary folder");
    let top = tmp.path().join("repo");
    fs::create_dir_all(&top).expect("a folder");
    fixture_git(&top, &["init", "-q"]);
    write(&top, "elsewhere/tool.sh");
    for f in START {
        write(&top.join("studio"), f);
    }
    fixture_git(&top, &["add", "-A"]);
    fixture_git(&top, &["commit", "-q", "-m", "start"]);
    fixture_git(&top, &["checkout", "-q", "-b", "work"]);
    let root = top.join("studio");
    let repo = fast_gate_git::Repo::open(&root).expect("a repo");
    assert_eq!(repo.prefix, "studio/");

    write(&root, "apps/web-admin/src/new.ts");
    let changed = repo
        .changed("main", |p| compiled.ignores_untracked(p))
        .expect("changed");
    let changes = Changes {
        paths: changed.paths,
        outside: changed.outside,
    };
    let (answer, _) = side::answer(&compiled, &changes);
    assert_eq!(
        answer.targets.into_iter().collect::<Vec<_>>(),
        ["web-admin"]
    );

    write(&top, "elsewhere/tool.sh");
    fs::write(top.join("elsewhere/tool.sh"), "changed\n").expect("an edit");
    let changed = repo
        .changed("main", |p| compiled.ignores_untracked(p))
        .expect("changed");
    assert_eq!(changed.outside, ["elsewhere/tool.sh"]);
    let changes = Changes {
        paths: changed.paths,
        outside: changed.outside,
    };
    let (_, plan) = side::answer(&compiled, &changes);
    assert_eq!(plan.outcome, Outcome::Unowned);
    assert!(
        plan.run
            .iter()
            .all(|t| t.reasons.iter().any(|r| r.why == Why::OutsideRoot))
    );
    // The tracked-file reader reads the fixture, never Studio.
    assert!(!read_only_git(&root, &["ls-files"]).is_empty());
}
