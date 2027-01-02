//! Run examples under the features of the declared build, but only for reached packages.
use super::*;

fn examples() -> Project {
    let p = project();
    for name in ALL {
        let path = p.root().join(name).join("src/lib.rs");
        let source = fs::read_to_string(&path).unwrap();
        let marker = p.git.join(format!("doc-{name}"));
        let code = format!("std::fs::write({marker:?}, b\"ran\").unwrap();");
        fs::write(path, format!("//! ```\n//! {code}\n//! ```\n{source}")).unwrap();
    }
    append(&p, "alpha/Cargo.toml", "\n[lib]\nname = 'renamed'\n");
    commit(p.root(), "one doctest in each package");
    p
}

fn append(p: &Project, name: &str, text: &str) {
    let path = p.root().join(name);
    let before = fs::read_to_string(&path).unwrap();
    fs::write(path, before + text).unwrap();
}

fn ran(p: &Project) -> Vec<&'static str> {
    ALL.into_iter()
        .filter(|name| fs::remove_file(p.git.join(format!("doc-{name}"))).is_ok())
        .collect()
}

#[test]
fn a_leaf_runs_only_its_own_doctest_with_the_declared_features() {
    let p = examples();
    append(
        &p,
        "client/src/lib.rs",
        "\n/// ```\n/// assert!(shared::extra());\n/// ```\npub fn example() {}\n",
    );
    let report = p.run(&CHANGED, &["client"]);
    assert_eq!(ran(&p), ["client"]);
    assert_eq!(report["cases"]["passed"], 3);
    let log = fs::read_to_string(target(&report, CHECK)["log"].as_str().unwrap()).unwrap();
    for name in ["alpha", "beta", "shared"] {
        assert!(
            log.contains(&format!("doctests of {name} did not run")),
            "{log}"
        );
    }
}

#[test]
fn a_broken_reached_doctest_fails_without_running_unrelated_suites() {
    let p = examples();
    append(
        &p,
        "beta/src/lib.rs",
        "\n/// ```\n/// panic!(\"broken example\");\n/// ```\npub fn broken() {}\n",
    );
    let report = p.run_in(p.root(), &CHANGED, (1, &["beta"]));
    assert_eq!(ran(&p), ["beta"]);
    assert_eq!(report["cases"]["passed"], 2);
    assert_eq!(report["cases"]["failed"], 1);
    assert!(
        report["failures"][0]["case"]
            .as_str()
            .unwrap()
            .contains("rustdoc/beta")
    );
}

#[test]
fn an_edited_library_and_its_consumer_both_run_doctests() {
    let p = examples();
    append(&p, "client/Cargo.toml", "\n[lib]\nproc-macro = true\n");
    commit(p.root(), "one proc-macro consumer");
    append(&p, "alpha/src/lib.rs", "\n// dependency edit\n");
    let report = p.run(&CHANGED, &["alpha", "client"]);
    assert_eq!(ran(&p), ["alpha", "client"]);
    assert_eq!(report["cases"]["passed"], 4);
    append(&p, "shared/src/lib.rs", "\n// used by everyone\n");
    let report = p.run(&CHANGED, &ALL);
    assert_eq!(ran(&p), ALL);
    assert_eq!(report["cases"]["passed"], 8);
}

#[test]
fn a_whole_request_after_the_leaf_still_runs_every_doctest() {
    let p = examples();
    append(&p, "beta/src/lib.rs", "\n// leaf edit\n");
    let first = p.run(&CHANGED, &["beta"]);
    let partial = ran(&p);
    p.run(&CHANGED, &[]);
    assert!(ran(&p).is_empty());
    let whole = p.run(&WHOLE, &ALL);
    assert_eq!(ran(&p), ALL);
    assert_eq!(whole["cases"]["passed"], 8);
    assert_eq!(partial, ["beta"]);
    assert_eq!(first["cases"]["passed"], 2);
}

/// The per-package fallback needs a feature that every package accepts by itself.
fn local_features() -> Project {
    let p = examples();
    for name in ["alpha", "client"] {
        append(
            &p,
            &format!("{name}/Cargo.toml"),
            "\n[features]\nmode = []\n",
        );
    }
    append(&p, "shared/Cargo.toml", "mode = []\n");
    p.sample.write(
        ".fastgate/boundaries/app.yaml",
        &format!("{APP}    features: [mode]\n"),
    );
    commit(p.root(), "each package accepts mode");
    p
}

#[test]
fn an_unidentified_rustdoc_call_retries_every_declared_suite() {
    let p = local_features();
    append(&p, "beta/src/lib.rs", "\n// edit\n");
    let tools = tempfile::tempdir().unwrap();
    let wrapper = tools.path().join("docs");
    crate::common::write_script(
        &wrapper,
        r#"#!/bin/sh
if [ "$CARGO_PKG_NAME" = beta ]; then unset CARGO_MANIFEST_DIR; fi
exec "$REAL_DOC" "$@"
"#,
    );
    let shim = format!(
        "if [ -n \"$FASTGATE_DOCTEST_PACKAGES\" ]; then export REAL_DOC=\"$RUSTDOC\" RUSTDOC='{}'; fi",
        wrapper.display()
    );
    let path = fixture::cargo_shim(tools.path(), &shim);
    check_all_docs(&p, "PATH", &path, &["beta"]);
}

fn check_all_docs(p: &Project, key: &str, value: &str, native: &[&str]) {
    let mut cmd = p.fastgate(p.root());
    let out = cmd
        .env(key, value)
        .args(["run", "--only", "tests", "--json"])
        .args(CHANGED)
        .output()
        .unwrap();
    let (report, exit) = document(&out);
    let log = fs::read_to_string(target(&report, CHECK)["log"].as_str().unwrap()).unwrap();
    assert_eq!(exit, 0, "{log}");
    assert_eq!(ran(p), ALL);
    assert_eq!(p.ran(), native);
    assert_eq!(report["cases"]["passed"], 4 + native.len() as u64);
}

#[test]
fn only_a_known_graph_and_the_stand_in_can_skip_every_suite() {
    let p = examples();
    append(&p, "client/Cargo.toml", "\n[lib]\ndoctest = false\n");
    commit(p.root(), "a leaf with no doctests");
    append(&p, "client/src/lib.rs", "\n// edit\n");
    let report = p.run(&CHANGED, &["client"]);
    assert!(ran(&p).is_empty());
    assert_eq!(report["cases"]["passed"], 1);
    append(&p, "client/Cargo.toml", "# changed manifest\n");
    let report = p.run(&CHANGED, &ALL);
    assert_eq!(ran(&p), ["alpha", "beta", "shared"]);
    assert_eq!(report["cases"]["passed"], 7);
}

#[test]
fn a_custom_rustdoc_or_a_missing_graph_keeps_the_whole_doctest_set() {
    let p = local_features();
    append(&p, "client/src/lib.rs", "\n// edit\n");
    p.run(&CHANGED, &["client"]);
    assert_eq!(ran(&p), ["client"]);
    append(&p, "client/src/lib.rs", "\n// use a custom rustdoc\n");
    check_all_docs(&p, "RUSTDOC", "rustdoc", &["client"]);
    append(&p, "client/src/lib.rs", "\n// failed graph probe\n");
    let tools = tempfile::tempdir().unwrap();
    let path = fixture::cargo_shim(
        tools.path(),
        "case \" $* \" in *' --all-features '*) exit 1;; esac",
    );
    check_all_docs(&p, "PATH", &path, &ALL);
}
