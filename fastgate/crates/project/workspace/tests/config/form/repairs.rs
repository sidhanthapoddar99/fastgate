//! Regression tests for config lowering, validation, and machine reserve boundaries.

use super::{Project, write};
use fastgate_workspace::config::build::reserve::AdmissionReserve;
use fastgate_workspace::config::keys::global::Reserve;
use fastgate_workspace::config::keys::options::CONFIG_DIR;
use fastgate_workspace::select::{Changes, Rung, for_rung, select};
use std::collections::BTreeSet;

const CARGO_WS: &str = "[workspace]\nmembers = [\"a\", \"b\"]\nresolver = \"2\"\n";
const CRATE_A: &str = "[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";
const CRATE_B: &str = "[package]\nname = \"b\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";

#[test]
fn absorbed_clippy_typecheck_keeps_boundary_follows_and_recipes() {
    let project = Project::new(&[
        ("Cargo.toml", CARGO_WS),
        ("a/Cargo.toml", CRATE_A),
        ("a/src/lib.rs", ""),
        ("b/Cargo.toml", CRATE_B),
        ("b/src/lib.rs", ""),
        (
            ".fastgate/recipes/gen.yaml",
            "run: [\"true\"]\nreads: []\nwrites: [\"b/gen.txt\"]\n",
        ),
        (
            ".fastgate/boundaries/a.yaml",
            "paths: [\"a/**\", \"b/Cargo.toml\"]\nlanguage: rust\nlint: true\nformat: false\ntypecheck: false\ntest: false\n",
        ),
        (
            ".fastgate/boundaries/b.yaml",
            "paths: [\"b/**\"]\nlanguage: rust\nlint: false\nformat: false\ntypecheck: { recipes: [gen] }\ntest: false\n",
        ),
    ]);
    let loaded = project.loaded();
    let target = &loaded.config.model.targets["a.lint"];
    let follows: Vec<&str> = target.follows.iter().map(|n| n.name.as_str()).collect();
    assert!(
        follows.contains(&"a") && follows.contains(&"b"),
        "{follows:?}"
    );
    assert!(loaded.config.recipes.needed(["a.lint"]).contains("gen"));
    assert_eq!(
        loaded.checks_for("typecheck", Some("b")),
        BTreeSet::from(["a.lint"])
    );
    assert!(loaded.checks_for("lint", Some("b")).is_empty());
    let changes = Changes {
        paths: vec!["b/src/lib.rs".into()],
        ..Changes::default()
    };
    let base = select(&loaded.compiled, &changes).expect("select");
    let plan = for_rung(&loaded.compiled, base, Rung::Lint).expect("lint plan");
    let selected: Vec<&str> = plan.run.iter().map(|p| p.name.as_str()).collect();
    assert!(selected.contains(&"a.lint"), "{selected:?}");
}

#[test]
fn config_dir_cannot_override_home_reserve_and_emits_fg2029() {
    let project = Project::new(&[(
        ".fastgate/boundaries/api.yaml",
        "paths: [\"api/**\"]\ncustom:\n  ok: { type: test, run: [\"true\"], reads: [] }\n",
    )])
    .home(&[("fastgate.yaml", "reserve:\n  cpu: \"2\"\n")]);
    let other = tempfile::tempdir().expect("other dir");
    write(
        other.path(),
        &[("fastgate.yaml", "reserve:\n  cpu: \"0\"\n")],
    );
    let dir = other.path().to_str().expect("utf8");
    let loaded = project.with(&[], &[(CONFIG_DIR.key, dir)]).expect("loads");
    assert_eq!(loaded.reserve.effective.cpu.value, "2");
    assert!(
        loaded.warnings.iter().any(|w| w.code.id == "FG2029"),
        "{:?}",
        loaded.warnings
    );
}

#[cfg(unix)]
#[test]
fn symlinked_config_folders_are_refused_while_linked_files_are_followed() {
    use std::os::unix::fs::symlink;
    let outside = tempfile::tempdir().expect("outside");
    write(outside.path(), &[("api.yaml", "paths: [\"api/**\"]\n")]);
    for folder in [
        ".fastgate/resources",
        ".fastgate/recipes",
        ".fastgate/scripts",
    ] {
        let project = Project::new(&[(".fastgate/boundaries/ok.yaml", "paths: [\"ok/**\"]\n")]);
        symlink(outside.path(), project.root.path().join(folder)).expect("symlink");
        let faults = project.load().expect_err("must refuse symlinked folder");
        assert!(
            faults.iter().any(|d| d.code.id == "FG2002"),
            "{folder}: {faults:?}"
        );
    }
    let project = Project::new(&[(".fastgate/boundaries/ok.yaml", "paths: [\"ok/**\"]\n")]);
    symlink(
        outside.path().join("api.yaml"),
        project.root.path().join(".fastgate/boundaries/api.yaml"),
    )
    .expect("symlink file");
    let loaded = project.load().expect("linked config file is followed");
    assert!(loaded.project.boundary.contains_key("api"));
}

#[test]
fn cmake_configure_looks_git_stays_out_of_reads() {
    let project = Project::new(&[
        ("CMakeLists.txt", ""),
        (
            ".fastgate/languages/c.yaml",
            "configure:\n  looks: [\".git\"]\n",
        ),
        (
            ".fastgate/boundaries/app.yaml",
            "paths: [\"src/**\"]\nlanguage: c\ntest:\n  unit:\n    looks: [\"marker.txt\"]\n",
        ),
    ]);
    let loaded = project.loaded();
    let target = &loaded.project.target["app.unit"].value;
    let reads: Vec<&str> = target.reads.iter().map(|s| s.value.as_str()).collect();
    assert!(
        !reads.contains(&".git") && !reads.contains(&"marker.txt"),
        "{reads:?}"
    );
    assert_eq!(target.configure_looks.len(), 1);
    assert_eq!(target.configure_looks[0].value, ".git");
    assert_eq!(target.looks.len(), 1);
    assert_eq!(target.looks[0].value, "marker.txt");
}

#[test]
fn set_reserve_validates_every_override_and_for_queue_validates() {
    let project = Project::new(&[(".fastgate/boundaries/api.yaml", "paths: [\"api/**\"]\n")]);
    let faults = project
        .set(&["reserve.cpu=bad", "reserve.cpu=2"])
        .expect_err("must refuse earlier invalid --set reserve.cpu");
    assert!(faults.iter().any(|d| d.code.id == "FG8013"), "{faults:?}");

    let queue_err = AdmissionReserve::for_queue(Reserve::default(), &["reserve.cpu=lots".into()])
        .expect_err("for_queue must validate reserve values");
    assert!(
        queue_err.iter().any(|d| d.code.id == "FG8013"),
        "{queue_err:?}"
    );
}

#[test]
fn case_insensitive_resource_and_recipe_names_and_bad_service_names_are_refused() {
    let dup_res = Project::new(&[
        (".fastgate/boundaries/api.yaml", "paths: [\"api/**\"]\n"),
        (
            ".fastgate/resources/db.yaml",
            "services:\n  a: { run: [\"true\"], reads: [] }\n",
        ),
        (
            ".fastgate/resources/Db.yaml",
            "services:\n  b: { run: [\"true\"], reads: [] }\n",
        ),
    ]);
    let faults = dup_res.load().expect_err("dup resource files");
    assert!(faults.iter().any(|d| d.code.id == "FG2020"), "{faults:?}");

    let dup_rec = Project::new(&[
        (".fastgate/boundaries/api.yaml", "paths: [\"api/**\"]\n"),
        (
            ".fastgate/recipes/gen.yaml",
            "run: [\"true\"]\nreads: []\nwrites: [\"a\"]\n",
        ),
        (
            ".fastgate/recipes/Gen.yaml",
            "run: [\"true\"]\nreads: []\nwrites: [\"b\"]\n",
        ),
    ]);
    let faults = dup_rec.load().expect_err("dup recipe files");
    assert!(faults.iter().any(|d| d.code.id == "FG2020"), "{faults:?}");

    let bad_svc = Project::new(&[
        (".fastgate/boundaries/api.yaml", "paths: [\"api/**\"]\n"),
        (
            ".fastgate/resources/db.yaml",
            "services:\n  \"@bad name\": { run: [\"true\"], reads: [] }\n",
        ),
    ]);
    let faults = bad_svc.load().expect_err("bad service name");
    assert!(faults.iter().any(|d| d.code.id == "FG2020"), "{faults:?}");
}

#[test]
fn unused_resource_emits_fg2061_and_when_asked_counts_as_used() {
    let project = Project::new(&[
        (
            ".fastgate/resources/db.yaml",
            "services:\n\
             \x20 base: { run: [\"true\"], export: [B], reads: [] }\n\
             \x20 asked: { depends-on: [base], run: [\"true\"], export: [A], reads: [] }\n\
             \x20 idle: { run: [\"true\"], export: [I], reads: [] }\n",
        ),
        (
            ".fastgate/boundaries/api.yaml",
            "paths: [\"api/**\"]\n\
             custom:\n\
             \x20 slow: { type: test, when: asked, run: [\"true\"], reads: [], resources: [db.asked] }\n",
        ),
    ]);
    let loaded = project.loaded();
    let unused: Vec<&str> = loaded
        .warnings
        .iter()
        .filter(|w| w.code.id == "FG2061")
        .map(|w| w.cause.as_str())
        .collect();
    assert_eq!(unused, vec!["no test target uses resource `db.idle`"]);
}

#[test]
fn boundary_parallel_reaches_custom_and_unreachable_top_keys_are_refused() {
    let project = Project::new(&[(
        ".fastgate/boundaries/api.yaml",
        "paths: [\"api/**\"]\nparallel: false\ncustom:\n\
         \x20 a: { type: test, run: [\"true\"], reads: [] }\n\
         \x20 b: { type: test, parallel: true, run: [\"true\"], reads: [] }\n",
    )]);
    let loaded = project.loaded();
    assert_eq!(
        loaded.project.target["api.a"]
            .value
            .parallel
            .as_ref()
            .map(|p| p.value),
        Some(false)
    );
    assert_eq!(
        loaded.project.target["api.b"]
            .value
            .parallel
            .as_ref()
            .map(|p| p.value),
        Some(true)
    );

    let bad = Project::new(&[
        (
            ".fastgate/recipes/gen.yaml",
            "run: [\"true\"]\nreads: []\nwrites: [\"out\"]\n",
        ),
        (
            ".fastgate/resources/db.yaml",
            "services:\n  s: { run: [\"true\"], reads: [] }\n",
        ),
        (
            ".fastgate/boundaries/a.yaml",
            "paths: [\"a/**\"]\nroot: a\nrecipes: [gen]\nresources: [db.s]\ntarget-dir: out\n",
        ),
    ]);
    let faults = bad.faults();
    assert!(faults.iter().any(|f| f.contains("`recipes`")), "{faults:?}");
    assert!(
        faults.iter().any(|f| f.contains("`resources`")),
        "{faults:?}"
    );
    assert!(
        faults.iter().any(|f| f.contains("`target-dir`")),
        "{faults:?}"
    );
    assert!(
        faults.iter().any(|f| f.contains("`language`")),
        "{faults:?}"
    );
}

#[test]
fn recipe_request_colliding_with_env_or_args_is_refused() {
    let env_clash = Project::new(&[
        (".fastgate/boundaries/api.yaml", "paths: [\"api/**\"]\n"),
        (
            ".fastgate/recipes/gen.yaml",
            "request: { PORT: port }\nenv: { PORT: \"1\" }\nrun: [\"true\"]\nreads: []\nwrites: [\"a\"]\n",
        ),
    ]);
    let faults = env_clash.faults();
    assert!(
        faults
            .iter()
            .any(|f| f.contains("`PORT` stands in `request`")),
        "{faults:?}"
    );

    let args_clash = Project::new(&[
        (".fastgate/boundaries/api.yaml", "paths: [\"api/**\"]\n"),
        (
            ".fastgate/recipes/gen.yaml",
            "request: { PORT: port }\nargs: { PORT: \"1\" }\nrun: [\"true\"]\nreads: []\nwrites: [\"a\"]\n",
        ),
    ]);
    let faults = args_clash.faults();
    assert!(
        faults
            .iter()
            .any(|f| f.contains("`PORT` stands in `request`")),
        "{faults:?}"
    );
}
