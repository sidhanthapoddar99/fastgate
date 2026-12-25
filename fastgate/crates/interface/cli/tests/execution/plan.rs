//! `fastgate plan` with explicit paths and with changes from a real Git repository.

use crate::common;
use crate::common::{Sample, code, git, stdout};
use serde_json::Value;
use std::fs;
use std::path::Path;

const CONFIG: &str = r#"
[selection]
ignore-untracked = ["Binary/**"]

[[rule]]
paths = ["**/README.md", "docs/**"]
ignore = true

[[rule]]
paths = ["lib/**"]
owner = "lib"

[[rule]]
paths = ["web/layout/**"]
owner = "layout"

[group.lib]
reaches = ["api", "web"]

[group.layout]
selects = ["web-focus"]

[boundary.lane-api]
paths = ["api/**"]
[target.api]
runner = "command"
command = ["true"]
boundary = 'lane-api'
reads = ["docs/api.md"]

[boundary.lane-web]
paths = ["web/**"]
[target.web]
runner = "command"
command = ["true"]
boundary = 'lane-web'

[target.web-focus]
boundary = 'lane-web'
runner = "command"
command = ["true"]
selection = "affected"
covered-by = ["web"]
"#;

fn write(dir: &Path, path: &str) {
    let file = dir.join(path);
    fs::create_dir_all(file.parent().expect("a parent")).expect("folders");
    fs::write(file, path).expect("a file");
}

/// An explicit project ID lets the plan read timing history without consulting Git.
fn project_without_git() -> Sample {
    let sample = Sample::without_repo(CONFIG);
    write_sources(sample.dir.path());
    sample
}

fn write_sources(dir: &Path) {
    for f in [
        "lib/a.rs",
        "api/b.py",
        "web/c.ts",
        "web/layout/d.ts",
        "README.md",
    ] {
        write(dir, f);
    }
}

/// The sample with this file's config and a few sources committed on `main`, HEAD on `work`.
fn project() -> Sample {
    let s = Sample::new();
    let dir = s.dir.path();
    crate::common::write_project(dir.join("fastgate.toml"), CONFIG).expect("config");
    write_sources(dir);
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "project"]);
    git(dir, &["checkout", "-q", "-b", "work"]);
    s
}

fn names(doc: &Value, key: &str) -> Vec<String> {
    doc[key]
        .as_array()
        .expect("a list")
        .iter()
        .map(|t| t["name"].as_str().expect("a name").to_owned())
        .collect()
}

#[test]
fn without_a_change_set_the_plan_is_every_default_target() {
    let s = project_without_git();
    let (doc, out) = s.json(&["plan"]);
    assert_eq!(code(&out), 0);
    assert_eq!(doc["outcome"], "full-run");
    assert_eq!(names(&doc, "targets"), ["api", "web"]);
    assert_eq!(doc["targets"][0]["tier"], "fast");
    assert_eq!(doc["targets"][0]["last_time"], Value::Null);
    assert_eq!(doc["skipped_untracked"], Value::Null);
    let text = stdout(&s.run(&["plan"]));
    assert!(text.contains("never run"), "{text}");
}

#[test]
fn a_plan_of_mixed_changes_gives_each_target_its_reasons_in_json_and_text() {
    let s = project();
    let dir = s.dir.path();
    fs::write(dir.join("lib/a.rs"), "changed").expect("an edit");
    fs::write(dir.join("web/layout/d.ts"), "changed").expect("an edit");
    // A rule ignores `docs/**`, but `api` reads this file.
    write(dir, "docs/api.md");
    write(dir, "Binary/setup.exe");
    write(dir, "api/two words.py");
    let (doc, out) = s.json(&["plan", "--changed", "main"]);
    assert_eq!(code(&out), 0, "{doc:#}");
    assert_eq!(doc["outcome"], "selected");
    assert!(doc["base"].as_str().is_some_and(|b| b.len() == 40));
    assert_eq!(doc["paths"].as_array().expect("paths").len(), 4, "{doc:#}");
    assert_eq!(names(&doc, "targets"), ["api", "web"]);
    let reasons = doc["targets"][0]["reasons"].as_array().expect("reasons");
    assert!(
        reasons
            .iter()
            .any(|r| r["kind"] == "reads" && r["path"] == "docs/api.md"),
        "a target reads an ignored path: {doc:#}"
    );
    let reason = &doc["targets"][1]["reasons"][0];
    let shown = ["path", "owner", "via"].map(|key| &reason[key]);
    assert_eq!(
        serde_json::json!([shown, reason["rule"]["glob"]]),
        serde_json::json!([["lib/a.rs", "lib", ["web"]], "lib/**"])
    );
    // The explicit group and the web boundary both contribute reasons.
    assert_eq!(
        doc["targets"][1]["paths"],
        serde_json::json!(["lib/a.rs", "web/layout/d.ts"])
    );
    assert_eq!(names(&doc, "covered"), ["web-focus"]);
    assert_eq!(doc["covered"][0]["covered_by"], "web");
    assert_eq!(doc["skipped_untracked"], 1);
    assert_eq!(
        doc["next"][0], "fastgate plan --explain 'api/two words.py'",
        "a path a shell would split is quoted"
    );
    let text = stdout(&s.run(&["plan", "--changed", "main"]));
    assert!(text.contains("1 untracked path(s) left out"), "{text}");
}

#[test]
fn an_unowned_path_reaches_no_target() {
    let s = project();
    write(s.dir.path(), "Makefile");
    let (doc, _) = s.json(&["plan", "--changed", "main"]);
    assert_eq!(doc["outcome"], "all-ignored");
    assert!(names(&doc, "targets").is_empty());
    assert_eq!(doc["paths"][0]["fate"], "unowned");
}

#[test]
fn a_docs_only_change_and_no_change_say_what_a_run_would_exit() {
    let s = project();
    let (doc, out) = s.json(&["plan", "--changed", "main"]);
    assert_eq!(code(&out), 0);
    assert_eq!(doc["outcome"], "nothing-changed");
    assert_eq!(doc["run_exit"], 3);
    fs::write(s.dir.path().join("README.md"), "changed").expect("an edit");
    let (doc, _) = s.json(&["plan", "--changed", "main"]);
    assert_eq!(doc["outcome"], "all-ignored");
    assert_eq!(doc["run_exit"], 0);
    assert!(stdout(&s.run(&["plan", "--changed", "main"])).contains("a run passes with exit 0"));
}

#[test]
fn explain_shows_the_rule_the_lost_rules_and_the_targets() {
    let s = project_without_git();
    let (doc, out) = s.json(&["plan", "--explain", "web/layout/d.ts"]);
    assert_eq!(code(&out), 0);
    let path = &doc["paths"][0];
    assert_eq!(path["owner"], "lane-web");
    assert_eq!(path["shadowed"][0]["glob"], "web/layout/**");
    assert_eq!(names(&doc, "targets"), ["web"]);
    let text = stdout(&s.run(&["plan", "--explain", "./web/layout/d.ts"]));
    assert!(
        text.contains("also matches, but the line above wins: `web/layout/**`"),
        "{text}"
    );
}

#[test]
fn explaining_a_path_outside_the_project_reaches_no_target() {
    let s = project_without_git();
    let outside = s.dir.path().parent().expect("a parent").join("x.rs");
    for path in [outside.to_str().expect("UTF-8"), "../sibling/README.md"] {
        let (doc, out) = s.json(&["plan", "--explain", path]);
        assert_eq!(code(&out), 0, "{path}: {doc:#}");
        assert_eq!(doc["outcome"], "all-ignored", "{path}");
        assert_eq!(doc["paths"][0]["fate"], "outside-root", "{path}");
        assert!(names(&doc, "targets").is_empty(), "{path}");
    }
    let root = s.dir.path().canonicalize().expect("a root");
    let inside = root.join("web/layout/d.ts");
    let (doc, _) = s.json(&["plan", "--explain", inside.to_str().expect("UTF-8")]);
    assert_eq!(doc["paths"][0]["owner"], "lane-web");
}

#[test]
fn a_bad_ref_exits_2() {
    let s = project();
    let (doc, out) = s.json(&["plan", "--changed", "no-such-ref"]);
    assert_eq!(code(&out), 2);
    assert_eq!(doc["diagnostics"][0]["code"], "FG3002");
}

#[test]
fn an_invalid_model_exits_2_before_any_selection() {
    let s = project_without_git();
    let bad = CONFIG.replace(
        "reaches = [\"api\", \"web\"]",
        "reaches = [\"api\", \"ghost\"]",
    );
    crate::common::write_project(s.dir.path().join("fastgate.toml"), bad).expect("config");
    let (doc, out) = s.json(&["plan"]);
    assert_eq!(code(&out), 2);
    assert_eq!(doc["diagnostics"][0]["code"], "FG4002");
}

#[test]
fn a_git_dir_naming_another_checkout_stops_with_exit_3() {
    let s = project();
    let other = project();
    let theirs = other.dir.path().join(".git");
    let out = s.run_env(
        &["plan", "--changed", "main", "--json"],
        &[("GIT_DIR", theirs.to_str().expect("UTF-8"))],
    );
    let doc: Value = serde_json::from_slice(&out.stdout).expect("a document");
    assert_eq!(code(&out), 3, "{doc:#}");
    assert_eq!(doc["diagnostics"][0]["code"], "FG3006");
}

#[test]
fn the_follow_up_for_a_project_below_the_git_root_climbs_out_for_an_outside_path() {
    let s = project();
    let dir = s.dir.path();
    fs::create_dir_all(dir.join("sub")).expect("a folder");
    for part in ["fastgate.toml", ".fastgate"] {
        fs::rename(dir.join(part), dir.join("sub").join(part)).expect("a move");
    }
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "nest"]);
    git(dir, &["branch", "-f", "main"]);
    write(dir, "top.txt");
    let out = s.run_in(
        &dir.join("sub"),
        &["plan", "--changed", "main", "--json"],
        &[],
    );
    let doc: Value = serde_json::from_slice(&out.stdout).expect("a document");
    assert_eq!(doc["paths"][0]["fate"], "outside-root", "{doc:#}");
    let next = doc["next"][0].as_str().expect("a next step");
    assert_eq!(next, "fastgate plan --explain ../top.txt");
}

/// The gate goes on without a kind of check that the project does not have, and so does the plan.
/// It says so each time, because an empty plan alone would read as a pass.
#[test]
fn a_kind_of_check_that_the_project_does_not_have_leaves_nothing_to_check() {
    let s = project();
    write(s.dir.path(), "lib/a.rs");
    for (rung, kind) in [
        ("lint", "lint"),
        ("format", "format check"),
        ("typecheck", "type check"),
        ("check", "command of the type `check`"),
    ] {
        let none = format!("nothing to check: the project has no {kind} that a change can select");
        for more in [&[][..], &["--changed", "main"], &["--explain", "lib/a.rs"]] {
            let args = [&["plan", "--rung", rung], more].concat();
            let out = s.run(&args);
            assert_eq!(code(&out), 0, "{args:?}: {}", common::stderr(&out));
            let said = stdout(&out);
            assert!(said.lines().any(|line| line == none), "{args:?}: {said}");
            let (doc, _) = s.json(&args);
            common::conforms(&s, &["plan"], &doc);
            assert_eq!(doc["targets"], serde_json::json!([]), "{doc:#}");
            assert_eq!(doc["rung"], rung, "{doc:#}");
        }
        let (doc, _) = s.json(&["plan", "--rung", rung]);
        assert_eq!(doc["run_exit"], 0, "{doc:#}");
    }
    let said = stdout(&s.run(&["plan", "--rung", "test"]));
    assert!(!said.contains("nothing to check"), "{said}");
}

/// A suite that runs only by name is named, so nobody takes the plan for all there is.
#[test]
fn a_plan_names_the_targets_that_run_only_by_name() {
    let sample = Sample::new();
    let target = |name: &str, more: &str| {
        format!(
            "[target.{name}]\nboundary = 'fixture'\nrunner = 'command'\ncommand = ['true']\n{more}"
        )
    };
    let parts = "[target.all]\nrunner = 'parts'\nparts = ['piece']\n";
    let main = target("unit", "") + &target("piece", "selection = 'opt-in'\n") + parts;
    let suites: String = (0..10)
        .map(|n| {
            target(
                &format!("suite-{n}"),
                &format!("selection = 'opt-in'\ndescription = 'Suite {n}'\n"),
            )
        })
        .collect();
    let whole = crate::common::bounded(main + &suites);
    crate::common::write_project(sample.dir.path().join("fastgate.toml"), whole).unwrap();
    let (doc, out) = sample.json(&["plan"]);
    assert_eq!(code(&out), 0, "{doc:#}");
    common::conforms(&sample, &["plan"], &doc);
    let planned = doc["targets"].as_array().unwrap().iter();
    let planned: Vec<_> = planned
        .map(|target| target["name"].as_str().unwrap())
        .collect();
    assert_eq!(planned, ["all", "unit"]);
    let left = doc["opt_in"].as_array().unwrap();
    assert_eq!(
        left.len(),
        10,
        "a part that its parent runs is not left out"
    );
    assert_eq!(left[0]["name"], "suite-0");
    assert_eq!(left[0]["description"], "Suite 0");
    let said = stdout(&sample.run(&["plan"]));
    assert!(
        said.contains(
            "\n10 with `when: asked`, run only by name or with `fastgate run --all`:\n  suite-0 "
        ),
        "{said}"
    );
    assert!(
        said.contains(
            "Suite 7\n  and 2 more; `fastgate plan --json` lists every one under `opt_in`\n"
        ),
        "{said}"
    );

    let out = sample.run(&["plan", "--json", "--explain", "README.md"]);
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(doc["opt_in"].is_null(), "{doc:#}");
}

#[test]
fn resource_changes_and_missing_proof_select_only_the_consumers_and_their_parents() {
    let sample = Sample::new();
    let root = sample.dir.path();
    let mail = ".fastgate/resources/team/mail.yaml";
    common::write(
        root,
        ".fastgate/boundaries/fixture.toml",
        "paths=['unrelated/**']\n[target.t]\nrunner='command'\ncommand=['true']",
    );
    let service = "inputs: []\nstart: [{run: [mail, serve]}]\nstop: []";
    common::write(root, "fastgate.toml", "");
    common::write(root, mail, service);
    common::write(
        root,
        ".fastgate/boundaries/api.toml",
        "paths=['src/**']\nresources=['mail']\n[target.client]\nrunner='command'\ncommand=['true']\n[target.part]\nrunner='command'\ncommand=['true']\nselection='opt-in'\n[target.suite]\nrunner='parts'\nparts=['part']\n[target.plain]\nrunner='command'\ncommand=['true']\nresources=[]\n[target.independent]\nrunner='parts'\nparts=['separate']\n[target.separate]\nrunner='command'\ncommand=['true']\nselection='opt-in'\nresources=[]",
    );
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "resource"]);
    // Every Git before 2.51 stops at this word, and an answer may not depend on Git's age.
    let tools = tempfile::tempdir().unwrap();
    let old = "case \"$*\" in *objectmode*) echo 'fatal: unknown format element: objectmode' >&2; exit 128;; esac";
    let path = common::fixture::shim(tools.path(), "git", old);
    let selected = || {
        let (doc, out) = sample.json_env(&["plan", "--changed", "HEAD"], &[("PATH", &path)]);
        assert_eq!(code(&out), 0, "{doc}");
        let mut got = names(&doc, "targets");
        got.sort();
        assert_eq!(got, ["client", "suite"], "{doc}");
        if root.join(mail).exists() {
            for target in doc["targets"].as_array().unwrap() {
                assert!(
                    target["reasons"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|reason| reason["path"] == mail),
                    "{doc}"
                );
            }
        }
    };
    selected();
    common::write(root, mail, &service.replace("serve", "listen"));
    selected();
    let api = root.join(".fastgate/boundaries/api.toml");
    let before = fs::read_to_string(&api).unwrap();
    fs::write(&api, before.replace("resources=['mail']", "resources=[]")).unwrap();
    fs::remove_file(root.join(mail)).unwrap();
    selected();
    fs::write(
        &api,
        before
            .replace("resources=['mail']", "resources=[]")
            .replace("src/**", "changed/**"),
    )
    .unwrap();
    let (doc, _) = sample.json(&["plan", "--changed", "HEAD"]);
    assert!(
        names(&doc, "targets").contains(&"plain".to_owned()),
        "{doc}"
    );
}

/// With one thread, each target starts after the one before it proved its resource. All three still
/// belong to the run.
#[test]
fn a_run_keeps_its_targets_while_each_proves_its_resource() {
    let p = Sample::new();
    let root = p.dir.path();
    let target = |name| {
        format!(
            "  {name}:\n    type: test\n    run: ['true']\n    reads: []\n    resources: [mail.main]\n"
        )
    };
    common::write(root, ".fastgate/fastgate.yaml", "");
    let targets = ["t", "u", "v"].map(target).concat();
    let boundary = format!("paths: ['app/**']\ncustom:\n{targets}");
    common::write(root, ".fastgate/boundaries/fixture.yaml", &boundary);
    let mail = "services:\n  main:\n    reads: []\n    run: ['true']\n    cleanup: ['true']\n";
    common::write(root, ".fastgate/resources/mail.yaml", mail);
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "three targets and their resource"]);
    let run = || {
        let mut command = p.kept_command();
        let out = command
            .env(fastgate_queue::TEST_MACHINE_ENV, "cpu=1")
            .args(["run", "--json", "--changed", "HEAD"])
            .output();
        let out = out.expect("the binary runs");
        let doc: Value = serde_json::from_slice(&out.stdout).expect("a report");
        (code(&out), doc)
    };
    let (exit, doc) = run();
    assert_eq!((exit, names(&doc, "targets").len()), (0, 3), "{doc}");
    let (exit, doc) = run();
    assert_eq!(exit, 3, "each resource is proven: {doc}");
}

#[test]
fn resource_reasons_keep_deleted_inputs_and_names_from_shell_commands() {
    let p = Sample::new();
    let root = p.dir.path();
    common::write(root, ".fastgate/fastgate.yaml", "");
    common::write(
        root,
        ".fastgate/boundaries/fixture.yaml",
        "paths: ['app/**']\ncustom:\n  client:\n    type: test\n    run: ['true']\n    \
         resources: [mail.main]\n  other:\n    type: test\n    run: ['true']\n",
    );
    common::write(
        root,
        ".fastgate/resources/mail.yaml",
        "services:\n  main:\n    reads: ['seed/*.sql']\n    run: [sh, -c, 'cat implicit.txt']\n    \
         ready: [touch, plan-invoked]\n    cleanup: ['true']\n",
    );
    write(root, "seed/one.sql");
    write(root, "implicit.txt");
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "fixtures"]);
    for path in ["seed/one.sql", "implicit.txt"] {
        fs::remove_file(root.join(path)).unwrap();
        let (doc, out) = p.json(&["plan", "--changed", "HEAD"]);
        assert_eq!(code(&out), 0, "{doc}");
        assert_eq!(names(&doc, "targets"), ["fixture.client"], "{doc}");
        assert!(
            doc["targets"][0]["reasons"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["path"] == path),
            "{doc}"
        );
        assert!(!root.join("plan-invoked").exists());
        write(root, path);
    }
}
