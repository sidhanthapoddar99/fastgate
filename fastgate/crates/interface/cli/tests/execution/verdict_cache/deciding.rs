//! Runs on a machine whose config lets the run graph decide.

use super::compared::{BOTH, group_project, group_ran};
use super::created::{MAKES, creates};
use super::red_ends;
use super::rust::run_targets;
use super::untold::home;
use super::whole::{CHECK, CUSTOM, Project};
use crate::common::cargo::{generate_lockfile, write_workspace};
use crate::common::{Sample, assert_reused, commit, target};
use std::fs;
use std::path::Path;

/// `project` on a machine where the graph decides.
fn decided(project: Project) -> Project {
    project.sample.lets_the_graph_decide();
    project
}

/// Deletes every pass below `folder`, and says how many there were.
fn delete_passes(folder: &Path) -> usize {
    let entries = fs::read_dir(folder).expect("a folder").flatten();
    let deleted = entries.map(|entry| match entry.path() {
        path if path.is_dir() => delete_passes(&path),
        path if entry.file_name().to_string_lossy().starts_with("pass-") => {
            fs::remove_file(path).expect("deleted");
            1
        }
        _ => 0,
    });
    deleted.sum()
}

/// No pass is left that could answer, and an edit still starts the test.
#[test]
fn the_graph_answers_by_itself_until_a_file_changes() {
    let project = decided(Project::custom(CUSTOM));
    project.fresh("the first run");
    for text in ["two", "three"] {
        let deleted = delete_passes(&home(&project).join("cache"));
        assert!(deleted > 0, "the passes are kept beside the graph");
        project.reused("the graph holds the green");
        project.write("data/input.txt", text);
        project.fresh_once("an edit");
    }
}

/// A red ends the greens of the graph and of the passes, whichever of them decides, so a machine can
/// change over at any time.
#[test]
fn a_red_under_one_rule_ends_the_green_under_every_other() {
    let project = red_ends::project(CUSTOM);
    for (before, after) in [
        ("decide", "beside"),
        ("beside", "decide"),
        ("decide", "off"),
        ("off", "decide"),
    ] {
        project.sample.run_graph(before);
        project.write("data/input.txt", &format!("{before}, then {after}"));
        project.fresh_once(before);
        red_ends::run(&project, &["--no-cache", CHECK], &["fail"], 1);
        project.sample.run_graph(after);
        project.fresh_once(&format!("red under {before}, then {after}"));
    }
}

/// The rule is no part of a key, so a red that a run saw under another one still counts when the
/// machine comes back to the first. The project has a service, whose keys take the machine's file
/// apart.
#[test]
fn a_red_under_another_rule_still_counts_on_the_way_back() {
    let project = red_ends::project(CUSTOM);
    project.write(
        ".fastgate/resources/mail.yaml",
        "services:\n  serve: { run: [mail, serve], cleanup: ['true'], reads: [] }\n",
    );
    commit(project.root(), "a service");
    let machine = home(&project).join("fastgate.yaml");
    let before = fs::read_to_string(&machine).expect("the config");
    let limit = format!("{before}resources:\n  container-memory: 64MiB\n");
    fs::write(&machine, limit).expect("the config");
    for between in ["off", "beside"] {
        project.sample.run_graph("decide");
        project.write("data/input.txt", &format!("red under {between}"));
        project.fresh_once("decide");
        project.sample.run_graph(between);
        red_ends::run(&project, &["--no-cache", CHECK], &["fail"], 1);
        project.sample.run_graph("decide");
        project.fresh_once(&format!("red under {between}, then decide"));
    }
}

/// What the machine says about itself is no part of what a test proved, so an edit of it starts
/// nothing. Neither does a limit that projects take from there, which makes no test pass.
#[test]
fn an_edit_of_the_machine_s_file_starts_nothing() {
    let project = Project::custom(CUSTOM);
    let machine = home(&project).join("fastgate.yaml");
    let before = fs::read_to_string(&machine).expect("the config");
    let set = |text: &str| fs::write(&machine, format!("{before}{text}")).expect("the config");
    project.fresh_once("the first run");
    for own in [
        "# a word\n",
        "check-updates: false\n",
        "retention:\n  history-days: 9\n",
        "run-graph: off\n",
        "run-graph: decide\n",
        "checks:\n  case-limit: 9s\n  fail-fast: false\n",
    ] {
        set(own);
        project.reused(own);
    }
}

/// The next run finds a file that was not there when this one looked.
#[test]
fn a_declared_file_that_the_run_creates_is_part_of_the_work_that_it_proved() {
    let project = decided(creates(MAKES, "    writes: [gen/made.txt]\n"));
    project.fresh("the first run");
    project.reused("the run after the one that created the file");
    project.write("gen/made.txt", "edited");
    project.fresh_once("an edit to the created file");
    fs::remove_file(project.root().join("gen/made.txt")).expect("removed");
    project.fresh_once("the created file deleted");
}

/// The build folder says whether `alpha` alone takes its group's build again. Without that build its
/// test fails, so the green of the group is no answer any more.
#[test]
fn a_green_of_the_group_answers_one_target_while_the_folder_holds_its_build() {
    let project = group_project();
    project.lets_the_graph_decide();
    group_ran(&project);
    let alone = || run_targets(&project, &[], &BOTH[..1], &[]);
    let (exit, held) = alone();
    assert_eq!(exit, 0, "{held}");
    assert_reused(&held, &BOTH[..1]);
    fs::remove_dir_all(project.dir.path().join("target")).expect("the build's products");
    let (exit, fresh) = alone();
    assert_eq!(exit, 1, "{fresh}");
    assert_eq!(target(&fresh, BOTH[0])["rust_build"], "alone", "{fresh}");
}

/// A boundary for one Rust package with only its `unit` tests.
fn rust_boundary(name: &str, paths: &str, uses: &str) -> (String, String) {
    let text = format!(
        "language: rust\npaths: [{paths}]\n{uses}lint: false\nformat: false\ntypecheck: false\n\
         case-limit: 30s\ntest: {{ unit: {{}} }}\n"
    );
    (format!("boundaries/{name}.yaml"), text)
}

/// `alpha` passes only when built alone and fails when `beta`'s feature is on. Once `beta` and
/// `gamma` leave the group's build in `target/`, a run of `alpha` takes that build and must not
/// reuse its earlier green from building alone. After `cargo clean`, both earlier greens still
/// answer without a rerun.
#[test]
fn an_alone_green_does_not_answer_once_the_folder_holds_the_groups_build() {
    let dep = ("boundaries/dep.yaml".into(), "paths: [dep/**]\n".into());
    let member = |name: &str| rust_boundary(name, &format!("{name}/**"), "uses: [dep]\n");
    let files = [member("alpha"), member("beta"), member("gamma"), dep];
    let refs: Vec<_> = files
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let project = Sample::with_config(&refs);
    project.lets_the_graph_decide();
    project.write(".gitignore", "target\n");
    let root = project.dir.path();
    let extra = "pub fn extra() -> bool { cfg!(feature = \"extra\") }\n";
    write_workspace(
        root,
        &[
            ("dep", "[features]\nextra = []\n", extra),
            (
                "alpha",
                "[dependencies]\ndep = { path = '../dep' }\n",
                "#[test]\nfn alpha() { assert!(!dep::extra()); }\n",
            ),
            (
                "beta",
                "[dependencies]\ndep = { path = '../dep', features = ['extra'] }\n",
                "#[test]\nfn beta() { assert!(dep::extra()); }\n",
            ),
            (
                "gamma",
                "[dependencies]\ndep = { path = '../dep' }\n",
                "#[test]\nfn gamma() {}\n",
            ),
        ],
    );
    generate_lockfile(root);
    commit(root, "alone green vs held group build");

    let (exit, alone) = run_targets(&project, &[], &["alpha.unit"], &[]);
    assert_eq!(exit, 0, "{alone}");
    assert_eq!(target(&alone, "alpha.unit")["rust_build"], "alone");

    let (exit, group) = run_targets(&project, &[], &["beta.unit", "gamma.unit"], &[]);
    assert_eq!(exit, 0, "{group}");
    assert_eq!(target(&group, "beta.unit")["rust_build"], "group");

    // The build folder now holds the group's build, so `alpha.unit` takes it and fails.
    let (exit, red) = run_targets(&project, &[], &["alpha.unit"], &[]);
    assert_eq!(exit, 1, "must not reuse alone green: {red}");
    assert_eq!(target(&red, "alpha.unit")["rust_build"], "group", "{red}");

    // Clearing the build folder leaves no group build; the group run still reuses its green.
    fs::remove_dir_all(root.join("target")).expect("cargo clean");
    let (exit, group_again) = run_targets(&project, &[], &["beta.unit", "gamma.unit"], &[]);
    assert_eq!(exit, 0, "{group_again}");
    assert_reused(&group_again, &["beta.unit", "gamma.unit"]);
}

/// A narrowed multi-package target that ran with its held whole build (`rust_build = "whole"`)
/// must not answer after `cargo clean`, when the narrowed run builds the changed package alone.
#[test]
fn a_narrowed_whole_build_green_does_not_answer_once_the_build_folder_is_empty() {
    let all = rust_boundary(
        "all",
        "alpha/**, beta/**, dep/**, Cargo.toml, Cargo.lock",
        "",
    );
    let project = Sample::with_config(&[(all.0.as_str(), all.1.as_str())]);
    project.lets_the_graph_decide();
    project.write(".gitignore", "target\n");
    let root = project.dir.path();
    let extra = "pub fn extra() -> bool { cfg!(feature = \"extra\") }\n";
    let alpha_test = "#[test]\nfn alpha() { assert!(dep::extra()); }\n";
    write_workspace(
        root,
        &[
            ("dep", "[features]\nextra = []\n", extra),
            (
                "alpha",
                "[dependencies]\ndep = { path = '../dep' }\n",
                alpha_test,
            ),
            (
                "beta",
                "[dependencies]\ndep = { path = '../dep', features = ['extra'] }\n",
                "#[test]\nfn beta() { assert!(dep::extra()); }\n",
            ),
        ],
    );
    generate_lockfile(root);
    commit(root, "multi-package target");

    // Warm the build folder with the whole target's build, then edit `alpha` so `--changed`
    // narrows to `alpha` while the whole build is still held.
    let (exit, whole) = run_targets(&project, &[], &["all.unit"], &[]);
    assert_eq!(exit, 0, "{whole}");
    project.write("alpha/src/lib.rs", &format!("// edit\n{alpha_test}"));
    let (exit, narrowed) = run_targets(&project, &["--changed", "HEAD"], &[], &[]);
    assert_eq!(exit, 0, "{narrowed}");
    assert_eq!(
        target(&narrowed, "all.unit")["rust_build"],
        "whole",
        "{narrowed}"
    );
    let (exit, reused) = run_targets(&project, &["--changed", "HEAD"], &[], &[]);
    assert_eq!(exit, 0, "{reused}");
    assert_reused(&reused, &["all.unit"]);

    // After `cargo clean`, the narrowed run builds `alpha` alone (without `beta`'s feature) and
    // fails, so it must not reuse the `"whole"` green.
    fs::remove_dir_all(root.join("target")).expect("cargo clean");
    let (exit, red) = run_targets(&project, &["--changed", "HEAD"], &[], &[]);
    assert_eq!(exit, 1, "must not reuse whole green: {red}");
    assert_eq!(target(&red, "all.unit")["rust_build"], "alone", "{red}");
}

/// `fastgate why` says what the graph decided, not what it "would have" done.
#[test]
fn why_speaks_of_what_the_graph_decided() {
    let project = decided(Project::custom(CUSTOM));
    let why = || {
        let out = project
            .sample
            .kept_command()
            .args(["why", CHECK])
            .output()
            .expect("why runs");
        crate::common::stdout(&out)
    };
    project.fresh("the first run");
    let first = why();
    assert!(first.contains("run graph: ran it, because "), "{first}");
    assert!(!first.contains("would have"), "{first}");

    project.reused("second run");
    let reused = why();
    assert!(
        reused.contains("run graph: reused the result of run ")
            && reused.contains("(the passes agreed)"),
        "{reused}"
    );
    assert!(!reused.contains("would have"), "{reused}");

    delete_passes(&home(&project).join("cache"));
    project.reused("graph alone");
    let alone = why();
    assert!(
        alone.contains("run graph: reused the result of run ")
            && alone.contains("(the passes saw: "),
        "{alone}"
    );
    assert!(!alone.contains("would have"), "{alone}");
}

fn expect_fresh_failure(project: &Project) {
    let run = |extra: &[&str]| run_targets(&project.sample, extra, &[CHECK], &[]);
    let (exit, report) = run(&[]);
    let (actual, fresh) = run(&["--no-cache"]);
    assert_eq!(actual, 1, "{fresh:#}");
    assert_eq!(exit, actual, "{report:#}");
}

#[test]
fn an_upgrade_of_an_explicit_tool_after_sh_c_can_fail_a_check() {
    let tools = tempfile::tempdir().unwrap();
    let path = tools.path().join("shellcheck");
    crate::common::write_script(&path, "#!/bin/sh\nexit 0\n");
    let command = format!("[sh, -c, '\"{}\" note']", path.display());
    let config = CUSTOM
        .replace("[sh, note]", &command)
        .replace("reads: []", "reads: [note]");
    let p = decided(Project::custom(&config));
    let (exit, report) = run_targets(&p.sample, &[], &[CHECK], &[]);
    assert_eq!(exit, 0, "{report:#}");
    crate::common::write_script(&path, "#!/bin/sh\nexit 1\n");
    expect_fresh_failure(&p);
}

#[test]
fn an_upgrade_of_a_tool_on_path_in_a_project_script_can_fail_a_check() {
    let tools = tempfile::tempdir().unwrap();
    let tool = tools.path().join("custom-lint");
    crate::common::write_script(&tool, "#!/bin/sh\nexit 0\n");
    let path_env = format!(
        "{}:{}",
        tools.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let p = decided(Project::custom(CUSTOM));
    p.write("note", "custom-lint\n");
    commit(p.root(), "script calls custom-lint on PATH");
    let env = [("PATH", path_env.as_str())];
    let (exit, report) = run_targets(&p.sample, &[], &[CHECK], &env);
    assert_eq!(exit, 0, "{report:#}");
    crate::common::write_script(&tool, "#!/bin/sh\nexit 1\n");
    let (exit, report) = run_targets(&p.sample, &[], &[CHECK], &env);
    let (actual, fresh) = run_targets(&p.sample, &["--no-cache"], &[CHECK], &env);
    assert_eq!(actual, 1, "{fresh:#}");
    assert_eq!(exit, actual, "{report:#}");
}

#[test]
fn a_detached_head_changes_the_symbolic_full_name() {
    for script in [
        "test \"$(git rev-parse --symbolic-full-name HEAD)\" != HEAD\n",
        "git log -1 --format=%D | grep -q 'HEAD -> '\n",
        "git status --branch --porcelain | grep -qv '^## HEAD'\n",
        "git status -sb | grep -qv '^## HEAD'\n",
    ] {
        let p = decided(Project::custom(CUSTOM));
        p.write("note", script);
        commit(p.root(), "require an attached branch");
        let (exit, report) = run_targets(&p.sample, &[], &[CHECK], &[]);
        assert_eq!(exit, 0, "{script}: {report:#}");
        crate::common::git(p.root(), &["switch", "--detach", "HEAD"]);
        expect_fresh_failure(&p);
    }
}

#[test]
fn coverage_run_branch_does_not_ask_git_for_the_branch() {
    let p = decided(Project::custom(CUSTOM));
    p.write(
        "note",
        "git rev-parse HEAD >/dev/null\necho coverage run --branch >/dev/null\n",
    );
    commit(p.root(), "coverage flag is not git status --branch");
    let (exit, report) = run_targets(&p.sample, &[], &[CHECK], &[]);
    assert_eq!(exit, 0, "{report:#}");
    crate::common::git(p.root(), &["switch", "--detach", "HEAD"]);
    let (exit, report) = run_targets(&p.sample, &[], &[CHECK], &[]);
    assert_eq!(exit, 0, "{report:#}");
    assert_eq!(
        report["targets"][0]["cache"]["state"], "reused",
        "{report:#}"
    );
}
