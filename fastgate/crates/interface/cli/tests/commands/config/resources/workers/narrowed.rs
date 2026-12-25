//! Any test of a target may use its service, and no look at Cargo's graph tells which one does. So a
//! run over a change runs the whole target, and its pass rests on the service like any other.
use super::service::project;
use super::*;

const API: &str = "\
language: rust
paths: [low/**, high/**, Cargo.toml, Cargo.lock]
lint: false
format: false
typecheck: false
test:
  unit:
    resources: [database.fake: { refresh: each-test }]
    env: { LOG: 'ROOT' }
";
/// Notes that it ran, with a copy of the service.
const SOURCE: &str = r#"#[test]
fn it() {
    use std::io::Write;
    assert!(std::env::var("DATABASE_URL").unwrap().starts_with("fake://"));
    let log = std::env::var("LOG").unwrap() + "/log";
    let log = std::fs::OpenOptions::new().append(true).open(log);
    log.unwrap().write_all(b"test NAME\n").unwrap();
}
"#;

/// A workspace of the packages `high` and `low`, where neither uses the other.
fn workspace(check: impl FnOnce(&Project, &Path, Env)) {
    let crates = ["high", "low"].map(|name| {
        let manifest = format!("[package]\nname='{name}'\nversion='0.1.0'\nedition='2024'\n");
        (name, manifest, SOURCE.replace("NAME", name))
    });
    let workspace = "[workspace]\nresolver='3'\nmembers=['high','low']\n";
    let mut files = vec![
        ("Cargo.toml".to_owned(), workspace),
        (".gitignore".to_owned(), "/target\n"),
    ];
    for (name, manifest, source) in &crates {
        files.push((format!("{name}/Cargo.toml"), manifest));
        files.push((format!("{name}/src/lib.rs"), source));
    }
    let files: Vec<_> = files.iter().map(|(path, text)| (&**path, *text)).collect();
    project(API, &files, |p, state, env| {
        common::cargo::generate_lockfile(p.dir.path());
        common::commit(p.dir.path(), "a lock file");
        with_cargo(env, |env| check(p, state, env));
    });
}

#[test]
fn a_run_over_a_change_runs_every_test_of_a_service_and_rests_on_it() {
    workspace(|p, state, env| {
        let changed = ["run", "--changed", "HEAD", "--json"];
        passed(p, &["run", "api.unit", "--json"], env);
        assert_eq!(said(state, "test").len(), 2);

        let source = SOURCE.replace("NAME", "low") + "// edited\n";
        common::write(p.dir.path(), "low/src/lib.rs", &source);
        let doc = passed(p, &changed, env);
        assert_eq!(since(state, 2), ["high", "low"], "{doc:#}");
        passed(p, &changed, env);
        assert_eq!(said(state, "test").len(), 4, "its pass answers");

        // The service has another file, which is no part of the change any more.
        common::write(p.dir.path(), "seed.txt", "later\n");
        commit_only(p, "seed.txt");
        passed(p, &changed, env);
        assert_eq!(since(state, 4), ["high", "low"], "it rests on the service");
        assert_eq!(said(state, "start").len(), 2);
        passed(p, &changed, env);
        assert_eq!(said(state, "test").len(), 6);
    });
}

/// The tests that ran after the first `seen`, sorted, because two packages may run at once.
fn since(state: &Path, seen: usize) -> Vec<String> {
    let mut ran = said(state, "test").split_off(seen);
    ran.sort();
    ran
}

fn commit_only(p: &Project, file: &str) {
    p.git(&["add", file]);
    p.git(&["commit", "-qm", "one file", "--", file]);
}
