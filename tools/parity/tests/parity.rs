//! The four parity checks against Studio's own selection. Each fails on any target Studio selects
//! that fast-gate does not, and on any extra target without an accepted explanation. Each writes
//! its report to target/parity/<check>.md.

use fast_gate_parity::compare::{Case, Report, compare};
use fast_gate_parity::studio::{Studio, in_child, isolated, read_only_git};
use fast_gate_parity::{arms, explained, oracle, side};
use fast_gate_select::{Changes, Outcome, Why};
use std::fs;
use std::path::Path;

fn case(label: impl Into<String>, paths: Vec<String>) -> Case {
    Case {
        label: label.into(),
        changes: Changes {
            paths,
            outside: Vec::new(),
        },
    }
}

#[test]
fn check_1_every_tracked_file_alone() {
    let studio = Studio::locate();
    let compiled = side::load(&studio.root);
    let cases: Vec<Case> = studio
        .tracked()
        .into_iter()
        .map(|p| case(format!("`{p}`"), vec![p]))
        .collect();
    assert!(
        cases.len() > 5000,
        "the testbed tracks {} files",
        cases.len()
    );
    compare("1-every-tracked-file", &studio, &compiled, &cases).assert_passes();
}

#[test]
fn check_2_a_path_per_crossing_arm_that_only_that_arm_decides() {
    let studio = Studio::locate();
    let compiled = side::load(&studio.root);
    let sh = fs::read_to_string(studio.root.join("scripts/common/targets.sh")).expect("targets.sh");
    let arms = arms::star_arms(&sh);
    assert!(arms.len() > 40, "found {} arms with a star", arms.len());
    let paths: Vec<String> = arms.iter().map(|a| arms::arm_path(&a.pattern)).collect();
    // Each path must get another answer from Studio once its arm is gone, or it proves nothing
    // about the port of that arm.
    let with_arm = oracle::run_cases(
        &studio.root,
        &paths.iter().map(|p| vec![p.clone()]).collect::<Vec<_>>(),
    );
    let tmp = tempfile::tempdir().expect("a temporary folder");
    let mut unproven = Vec::new();
    for ((arm, path), before) in arms.iter().zip(&paths).zip(&with_arm) {
        let file = tmp.path().join("targets.sh");
        fs::write(&file, arms::without(&sh, arm)).expect("the changed copy");
        let after = &oracle::run_cases_with(&studio.root, Some(&file), &[vec![path.clone()]])[0];
        if after == before {
            unproven.push(arm.pattern.as_str());
        }
    }
    // An arm outside UNOBSERVABLE needs a path of its own in arms::CHOSEN_PATHS; a listed arm that
    // a path can now prove leaves the list.
    assert_eq!(
        unproven,
        arms::UNOBSERVABLE,
        "the arms whose path Studio answers alike without them"
    );
    let cases: Vec<Case> = arms
        .iter()
        .zip(paths)
        .map(|(a, path)| case(format!("`{path}` for arm `{}`", a.pattern), vec![path]))
        .collect();
    compare("2-path-per-arm", &studio, &compiled, &cases).assert_passes();
}

#[test]
fn check_2_every_literal_arm_as_a_path_of_its_own() {
    let studio = Studio::locate();
    let compiled = side::load(&studio.root);
    let sh = fs::read_to_string(studio.root.join("scripts/common/targets.sh")).expect("targets.sh");
    let paths: Vec<String> = arms::literal_arms(&sh)
        .into_iter()
        .map(|a| a.pattern)
        .collect();
    assert!(paths.len() > 100, "found {} literal arms", paths.len());
    // The one literal arm whose file is gone, which check 1 cannot reach.
    let gone = "apps/packages/contracts/editor-shortcuts.json";
    assert!(paths.iter().any(|p| p == gone), "{paths:?}");
    let cases: Vec<Case> = paths
        .into_iter()
        .map(|p| case(p.clone(), vec![p]))
        .collect();
    compare("2-literal-arms", &studio, &compiled, &cases).assert_passes();
}

#[test]
fn a_wrong_port_of_an_arm_whose_file_is_gone_is_caught() {
    let studio = Studio::locate();
    let wrong = mutated(
        &studio,
        "[group.editor-shortcuts-contract]\nreaches = [\"platform-api\", \"shared\", \"jacquard-frontend\"]",
        "[group.editor-shortcuts-contract]\nreaches = [\"shared\", \"jacquard-frontend\"]",
    );
    let path = "apps/packages/contracts/editor-shortcuts.json";
    let report = compare(
        "mutation-gone-arm",
        &studio,
        &wrong,
        &[case(path, vec![path.into()])],
    );
    assert!(
        !report.passes(),
        "dropping the reach to platform-api must fail"
    );
}

#[test]
fn check_3_two_hundred_commits_of_main() {
    let studio = Studio::locate();
    let compiled = side::load(&studio.root);
    let history = studio.history("main", 200);
    assert_eq!(history.len(), 200);
    let cases: Vec<Case> = history
        .into_iter()
        .map(|(commit, paths)| {
            case(
                format!("commit {} ({} paths)", &commit[..10], paths.len()),
                paths,
            )
        })
        .collect();
    let report = compare("3-history-of-main", &studio, &compiled, &cases);
    println!(
        "fallback to every default target: oracle {} of 200, fast-gate {} of 200",
        report.fallback_oracle, report.fallback_fast_gate
    );
    report.assert_passes();
}

// ── check 4: git fixtures ──────────────────────────────────────────────────────────────────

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
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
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

fn check_4_git_fixtures_body() {
    let studio = Studio::locate();
    let compiled = side::load(&studio.root);
    type Setup = fn(&Path);
    // Each scenario, and for one that selects nothing, the outcome and the exit a run takes.
    type Empty = Option<(Outcome, Option<u8>)>;
    let scenarios: &[(&str, Setup, Empty)] = &[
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
    ];
    let mut report = Report::new("4-git-fixtures", &studio);
    for (name, setup, expected) in scenarios {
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
        let c = case(*name, changed.paths);
        let (answer, plan) = side::answer(&compiled, &c.changes);
        if let Some((outcome, exit)) = expected {
            assert_eq!(plan.outcome, *outcome, "{name}");
            assert_eq!(
                plan.outcome.run_exit(),
                *exit,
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
    let exe = std::env::current_exe().expect("the test binary");
    let mut run = isolated(exe.to_str().expect("a UTF-8 path"), tmp.path());
    if let Some(studio) = std::env::var_os("FASTGATE_PARITY_STUDIO") {
        run.env("FASTGATE_PARITY_STUDIO", studio);
    }
    let out = run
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
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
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

// ── the checks can fail ──────────────────────────────────────────────────────────────────────

/// Studio's fast-gate.toml with one edit, loaded from a temporary file.
fn mutated(studio: &Studio, from: &str, to: &str) -> fast_gate_select::Compiled {
    let text = fs::read_to_string(studio.root.join("fast-gate.toml")).expect("fast-gate.toml");
    let wrong = text.replacen(from, to, 1);
    assert_ne!(wrong, text, "the mutation `{from}` applies");
    let tmp = tempfile::tempdir().expect("a temporary folder");
    let file = tmp.path().join("fast-gate.toml");
    fs::write(&file, wrong).expect("the mutated file");
    side::load_file(&file)
}

#[test]
fn a_wrong_owner_is_caught_as_a_missing_target() {
    let studio = Studio::locate();
    let wrong = mutated(
        &studio,
        "paths = [\"apps/web-admin/**\"]\nowner = \"web-admin\"",
        "paths = [\"apps/web-admin/**\"]\nowner = \"web-workspace\"",
    );
    let cases = [case(
        "web-admin",
        vec!["apps/web-admin/src/main.tsx".into()],
    )];
    let report = compare("mutation-owner", &studio, &wrong, &cases);
    assert!(report.missing.iter().any(|m| m.target == "web-admin"));
    assert!(report.unexplained().any(|e| e.target == "web-workspace"));
}

#[test]
fn a_star_ported_as_one_folder_is_caught_by_a_nested_path() {
    let studio = Studio::locate();
    let wrong = mutated(
        &studio,
        "paths = [\"apps/platform-api/**\"]",
        "paths = [\"apps/platform-api/*\"]",
    );
    let path = arms::nested_path("apps/platform-api/*");
    let report = compare(
        "mutation-star",
        &studio,
        &wrong,
        &[case("nested", vec![path])],
    );
    // The nested path is unowned in the wrong port, so fast-gate runs every default target: the
    // check sees the status change, and the extras have no accepted explanation.
    assert_eq!(report.unexplained_status().count(), 1);
    assert!(report.unexplained().next().is_some());
}

#[test]
fn dropping_the_nested_native_glob_or_the_vendor_read_fails_its_own_case() {
    let studio = Studio::locate();
    let chosen = |pattern: &str| arms::arm_path(pattern);
    let mutations = [
        (
            "\n  \"apps/packages/documents/jacquard-design/web/**/*.native.test.*/**\",",
            "",
            chosen("apps/packages/documents/jacquard-design/web/*.native.test.*"),
        ),
        (
            ", \"apps/packages/documents/**/vendor/**\"",
            "",
            chosen("apps/packages/documents/*/vendor/*"),
        ),
    ];
    for (from, to, path) in mutations {
        let wrong = mutated(&studio, from, to);
        let right = side::load(&studio.root);
        let cases = [case(path.clone(), vec![path.clone()])];
        assert!(
            compare("mutation-arm", &studio, &right, &cases).passes(),
            "`{path}` passes with the port as it is"
        );
        assert!(
            !compare("mutation-arm", &studio, &wrong, &cases).passes(),
            "`{path}` must fail once `{}` is gone",
            from.trim()
        );
    }
}

#[test]
fn a_document_in_a_vendor_folder_selects_ctl_through_the_vendor_read() {
    let studio = Studio::locate();
    let compiled = side::load(&studio.root);
    let path = "apps/packages/documents/vector/vendor/acme/README.md";
    let report = compare(
        "vendor-readme",
        &studio,
        &compiled,
        &[case(path, vec![path.into()])],
    );
    let extras: Vec<(&str, Option<&str>)> = report
        .extras
        .iter()
        .map(|e| (e.target.as_str(), e.explanation))
        .collect();
    assert_eq!(
        extras,
        [("ctl", Some(explained::VENDOR_DOC_SELECTS_CTL))],
        "Studio runs no suite; fast-gate runs ctl, for the vendor read alone"
    );
    assert!(report.status_differences.iter().all(|d| d.explained));
    report.assert_passes();
}

/// The faults the committed project schema on main finds in a fast-gate.toml, as an editor would.
fn schema_faults(text: &str) -> Vec<String> {
    let file = repo_root().join("apps/fast-gate/schemas/fast-gate.schema.json");
    let schema: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(file).expect("the schema")).expect("JSON");
    let doc: toml::Value = toml::from_str(text).expect("TOML");
    let doc = serde_json::to_value(doc).expect("JSON");
    let validator = jsonschema::validator_for(&schema).expect("a valid schema");
    validator
        .iter_errors(&doc)
        .map(|e| format!("{}: {e}", e.instance_path()))
        .collect()
}

#[test]
fn studios_file_passes_the_committed_schema() {
    let studio = Studio::locate();
    let text = fs::read_to_string(studio.root.join("fast-gate.toml")).expect("fast-gate.toml");
    assert!(
        !text.contains("include") || !text.lines().any(|l| l.trim_start().starts_with("include")),
        "Studio's file includes others, so the merged document is not this one file"
    );
    assert_eq!(schema_faults(&text), Vec::<String>::new());
    let wrong = text.replacen(
        "[target.platform-api]\n",
        "[target.platform-api]\nbudgte = \"5s\"\n",
        1,
    );
    assert_ne!(wrong, text);
    assert_eq!(
        schema_faults(&wrong).len(),
        1,
        "an unknown key fails the schema"
    );
}

#[test]
fn the_tree_check_on_studio_has_no_errors() {
    let studio = Studio::locate();
    let compiled = side::load(&studio.root);
    let found = fast_gate_select::check_tree(&compiled, &studio.tracked());
    let lines: Vec<String> = found.iter().map(ToString::to_string).collect();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/parity");
    fs::create_dir_all(&dir).expect("the report folder");
    fs::write(dir.join("tree-check.txt"), lines.join("\n") + "\n").expect("the report");
    println!("{}", lines.join("\n"));
    assert_eq!(fast_gate_diag::exit_code(&found), 0, "only warnings");
}

// ── the harness in the gate ──────────────────────────────────────────────────────────────────

/// The repo's root, two folders above this package.
fn repo_root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("the repo root")
}

#[test]
fn a_change_to_an_imported_crate_reaches_the_parity_row_of_the_gate() {
    let root = repo_root();
    let manifest = fs::read_to_string(root.join("tools/parity/Cargo.toml")).expect("Cargo.toml");
    let imported: Vec<&str> = manifest
        .lines()
        .filter_map(|l| l.split_once("path = \"../../")?.1.split_once('"'))
        .map(|(path, _)| path)
        .collect();
    assert!(imported.len() >= 4, "{imported:?}");
    assert!(
        imported.iter().all(|p| p.starts_with("apps/fast-gate/")),
        "{imported:?}"
    );
    let script = "source scripts/gate/_changed.sh; echo \"${GATE_REACHES[fast-gate]:-}\"";
    let out = isolated("bash", &root)
        .current_dir(&root)
        .args(["-c", script])
        .output()
        .expect("bash runs");
    let reached = String::from_utf8_lossy(&out.stdout);
    assert!(
        reached.split_whitespace().any(|t| t == "parity"),
        "a change under apps/fast-gate/ must reach the parity row: GATE_REACHES[fast-gate] is `{}`",
        reached.trim()
    );
}

// ── the review edges ─────────────────────────────────────────────────────────────────────────

#[test]
fn both_review_edges_are_in_the_port() {
    let studio = Studio::locate();
    let missing = explained::missing_edges(&side::load(&studio.root));
    assert!(missing.is_empty(), "{missing:#?}");
}

#[test]
fn dropping_either_review_edge_is_caught() {
    let studio = Studio::locate();
    let no_db = mutated(
        &studio,
        "reaches = [\"document-service-db\"]\n# Review edge: the API's tests",
        "reaches = []\n# Review edge: the API's tests",
    );
    assert_eq!(
        explained::missing_edges(&no_db),
        [explained::API_REACHES_SERVICE_DB]
    );
    let wide = mutated(
        &studio,
        "reads = [\"apps/packages/web-shared/api/fixtures/project-events.json\"]",
        "reads = [\"apps/packages/web-shared/api/fixtures/*.json\"]",
    );
    assert_eq!(
        explained::missing_edges(&wide),
        [explained::PROJECT_EVENTS_SELECTS_API],
        "a read wider than the one fixture is not the reviewed edge"
    );
}

#[test]
fn two_empty_plans_with_different_run_exits_are_a_failure() {
    use fast_gate_parity::compare::Report;
    use fast_gate_parity::oracle::{Answer, Status};
    let studio = Studio::locate();
    let compiled = side::load(&studio.root);
    let c = case("docs only", vec!["README.md".into()]);
    let (answer, plan) = side::answer(&compiled, &c.changes);
    assert_eq!(answer.status, Status::Docs);
    // An oracle that said "nothing changed" selects the same empty set, but a run exits 3, not 0.
    let swapped = Answer {
        status: Status::Empty,
        targets: answer.targets.clone(),
    };
    let mut report = Report::new("mutation-status", &studio);
    report.add(&c, &swapped, &answer, &plan);
    assert_eq!(report.unexplained_status().count(), 1);
    let passed = std::panic::catch_unwind(|| report.assert_passes()).is_ok();
    assert!(!passed, "a status difference fails the check");
}
