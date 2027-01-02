//! Exercise Cargo's actual build and execution from a changed-workspace plan.

use super::{crates_in, json_with};
use crate::common::cargo::{generate_lockfile, write_workspace};
use crate::common::kinds::kind;
use crate::common::{LIGHT_JOBS, Sample, commit, fixture, guard_off, write};
use std::{fs, path::Path};

#[test]
fn changed_builds_follow_the_package_graph_and_named_test_source() {
    let sample = scoped_workspace();
    let root = sample.dir.path();
    let calls = root.join(".git/build-calls");
    let path = fixture::cargo_shim(
        sample.home.path(),
        &format!(r#"if [ "$1" = test ]; then printf '%s\n' "$*" >> {calls:?}; fi"#),
    );
    let env = [LIGHT_JOBS, ("PATH", path.as_str())];

    for (file, packages, test) in [
        ("consumer/src/lib.rs", &["consumer"][..], None),
        ("provider/src/lib.rs", &["consumer", "provider"][..], None),
        ("consumer/qa/check.rs", &["consumer"][..], Some("focused")),
    ] {
        let file = root.join(file);
        let before = fs::read_to_string(&file).unwrap();
        fs::write(&file, format!("{before}\n// a changed input\n")).unwrap();
        let (plan, exit) = json_with(&sample, &["plan", "--changed", "HEAD"], &env);
        assert_eq!(exit, 0, "{plan}");
        assert_eq!(plan["targets"].as_array().unwrap().len(), 1, "{plan}");
        assert_eq!(plan["targets"][0]["name"], "all.unit");

        fs::write(&calls, "").unwrap();
        let (run, exit) = json_with(
            &sample,
            &["run", "--only", "tests", "--changed", "HEAD"],
            &env,
        );
        assert_eq!(exit, 0, "{run}");
        assert_builds(&calls, packages, test);
        if test.is_some() && !guard_off() {
            fs::write(&calls, "").unwrap();
            let (gate, _) = json_with(
                &sample,
                &["run", "--delta", "HEAD", "--max-memory", "3GiB"],
                &env,
            );
            assert_eq!(kind(&gate, "tests")["status"], "passed", "{gate}");
            assert_builds(&calls, packages, test);
        }
        fs::write(file, before).unwrap();
    }

    // Changes to the workspace manifest disable the scope. The whole boundary checks the otherwise
    // untouched red package as well.
    let manifest = root.join("Cargo.toml");
    let text = fs::read_to_string(&manifest).unwrap();
    fs::write(manifest, format!("{text}\n# changed workspace settings\n")).unwrap();
    fs::write(&calls, "").unwrap();
    let (run, exit) = json_with(
        &sample,
        &["run", "--only", "tests", "--changed", "HEAD"],
        &env,
    );
    assert_eq!(exit, 1, "{run}");
    assert_builds(&calls, &EVERY, None);
}

/// A file that Cargo knows nothing of can be read by a test of any package.
#[test]
fn a_changed_data_file_runs_every_package_of_the_boundary() {
    let sample = scoped_workspace();
    let root = sample.dir.path();
    write(root, "provider/data/x.txt", "one\n");
    commit(root, "a data file");
    let calls = root.join(".git/build-calls");
    let path = fixture::cargo_shim(
        sample.home.path(),
        &format!(r#"if [ "$1" = test ]; then printf '%s\n' "$*" >> {calls:?}; fi"#),
    );
    write(root, "provider/data/x.txt", "two\n");
    let env = [LIGHT_JOBS, ("PATH", path.as_str())];
    let (run, exit) = json_with(
        &sample,
        &["run", "--only", "tests", "--changed", "HEAD"],
        &env,
    );
    assert_eq!(exit, 1, "{run}");
    assert_builds(&calls, &EVERY, None);
}

/// A group over the packages `one` and `two`. It names a data file that a test in `two` reads.
fn group_with_a_data_file() -> Sample {
    let crates = "language: rust\npaths: ['Cargo.*', one/**, two/**]\ncase-limit: 2m\n\
                  lint: false\nformat: false\ntypecheck: false\n\
                  test: { unit: { reads: [data/x.txt] } }\n";
    let sample = Sample::with_config(&[
        ("fastgate.yaml", "gate: { without: [lint, typecheck] }\n"),
        ("boundaries/crates.yaml", crates),
    ]);
    let root = sample.dir.path();
    let reads = "#[test]\nfn reads() {\n    let text = std::fs::read_to_string(\"../data/x.txt\");\n    \
                 assert_eq!(text.unwrap(), \"one\");\n}\n";
    let crates = [("one", "", "#[test]\nfn fine() {}\n"), ("two", "", reads)];
    write_workspace(root, &crates);
    write(root, ".gitignore", "target/\n");
    write(root, "data/x.txt", "one");
    generate_lockfile(root);
    commit(root, "a group that names a file");
    sample
}

/// Else the gate would pass over the package that reads the file, where a plain run is red.
#[test]
fn a_file_that_the_group_names_runs_every_package() {
    let sample = group_with_a_data_file();
    let root = sample.dir.path();
    let run = |args: &[&str]| {
        let (report, exit) = json_with(&sample, args, &[LIGHT_JOBS]);
        let rung = match args {
            ["run", "--delta", "HEAD", ..] => kind(&report, "tests").clone(),
            _ => report,
        };
        (exit, rung["cases"]["selected"].clone(), rung)
    };
    let (exit, cases, report) = run(&["run", "--only", "tests"]);
    assert_eq!((exit, cases), (0, 2.into()), "{report}");

    // A change of one package alone still runs the tests of that package alone.
    write(root, "one/src/lib.rs", "#[test]\nfn still_fine() {}\n");
    let (exit, cases, report) = run(&["run", "--only", "tests", "--changed", "HEAD"]);
    assert_eq!((exit, cases), (0, 1.into()), "{report}");

    write(root, "data/x.txt", "two");
    let changed: [&[&str]; 3] = [
        &["run", "--delta", "HEAD", "--max-memory", "3GiB"],
        &["run", "--only", "tests", "--changed", "HEAD"],
        &["run", "--only", "tests"],
    ];
    for args in changed.into_iter().skip(usize::from(guard_off())) {
        let (exit, cases, report) = run(args);
        assert_eq!((exit, cases), (1, 2.into()), "{args:?}: {report}");
    }
}

/// The packages of the boundary that has the whole workspace.
pub(super) const EVERY: [&str; 3] = ["consumer", "independent", "provider"];

pub(super) fn scoped_workspace() -> Sample {
    let all = "language: rust\npaths: ['**']\ncase-limit: 2m\n\
               lint: false\nformat: false\ntypecheck: false\ntest: { unit: {} }\n";
    let sample = Sample::with_config(&[("boundaries/all.yaml", all)]);
    add_scoped_crates(&sample);
    sample
}

/// Commits the workspace whose test in `independent` fails, and `consumer` with a named test.
fn add_scoped_crates(sample: &Sample) {
    crates_in(sample);
    let root = sample.dir.path();
    let red = "#[test]\nfn full_workspace_only() { panic!(\"independent test not selected\"); }\n";
    write(root, "independent/src/lib.rs", red);
    let consumer = root.join("consumer/Cargo.toml");
    let manifest = fs::read_to_string(&consumer).unwrap();
    fs::write(
        consumer,
        format!("{manifest}\n[[test]]\nname = 'focused'\npath = 'qa/check.rs'\n"),
    )
    .unwrap();
    write(
        root,
        "consumer/qa/check.rs",
        "#[test]\nfn selected_integration() {}\n",
    );
    commit(root, "built-in Rust workspace");
}

pub(super) fn assert_builds(calls: &Path, packages: &[&str], test: Option<&str>) {
    let output = fs::read_to_string(calls).unwrap();
    let builds: Vec<Vec<_>> = output
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>())
        .filter(|args| args.contains(&"--no-run"))
        .collect();
    let [args] = builds.as_slice() else {
        panic!("expected one discovery build: {output}");
    };
    let values = |flag| {
        args.windows(2)
            .filter_map(move |pair| (pair[0] == flag).then_some(pair[1]))
    };
    assert_eq!(values("-p").collect::<Vec<_>>(), packages, "{output}");
    assert_eq!(
        values("--test").collect::<Vec<_>>(),
        test.into_iter().collect::<Vec<_>>(),
        "{output}"
    );
    if test.is_some() {
        assert!(
            !output
                .lines()
                .any(|line| line.split_whitespace().any(|arg| arg == "--doc")),
            "{output}"
        );
    }
}
