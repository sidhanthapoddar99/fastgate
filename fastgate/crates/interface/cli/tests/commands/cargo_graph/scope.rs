//! Exercise Cargo's actual build and execution from a changed-workspace plan.

use super::{json_with, workspace_in};
use crate::common::cargo::{generate_lockfile, write_workspace};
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
        assert_eq!(plan["targets"][0]["name"], "workspace");

        fs::write(&calls, "").unwrap();
        let (run, exit) = json_with(&sample, &["run", "--changed", "HEAD"], &env);
        assert_eq!(exit, 0, "{run}");
        assert_builds(&calls, packages, test);
        if test.is_some() && !guard_off() {
            fs::write(&calls, "").unwrap();
            let (gate, _) = json_with(
                &sample,
                &["gate", "--delta", "HEAD", "--max-memory", "3GiB"],
                &env,
            );
            assert_eq!(gate["rungs"][2]["status"], "passed", "{gate}");
            assert_builds(&calls, packages, test);
        }
        fs::write(file, before).unwrap();
    }

    // Changes to the workspace manifest disable the scope. The full configured workspace
    // checks the otherwise untouched red package as well.
    let manifest = root.join("Cargo.toml");
    let text = fs::read_to_string(&manifest).unwrap();
    fs::write(manifest, format!("{text}\n# changed workspace settings\n")).unwrap();
    fs::write(&calls, "").unwrap();
    let (run, exit) = json_with(&sample, &["run", "--changed", "HEAD"], &env);
    assert_eq!(exit, 1, "{run}");
    assert_builds(&calls, &[], None);
}

/// A suite with one Rust part, a workspace of the packages `one` and `two`. The suite names a data
/// file that a test in `two` reads, and the part does not.
fn suite_with_a_data_file() -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    let config = "[gate]\nwithout = ['lint', 'typecheck']\n\
                  [boundary.crates]\npaths = ['Cargo.*', 'one/**', 'two/**']\n\
                  [target.leaf]\nboundary = 'crates'\nrunner = 'rust'\nselection = 'opt-in'\n\
                  budget = '60s'\n\
                  [target.suite]\nboundary = 'crates'\nrunner = 'parts'\nparts = ['leaf']\n\
                  reads = ['data/x.txt']\n";
    crate::common::write_project(root.join("fastgate.toml"), config).unwrap();
    let reads = "#[test]\nfn reads() {\n    let text = std::fs::read_to_string(\"../data/x.txt\");\n    \
                 assert_eq!(text.unwrap(), \"one\");\n}\n";
    let crates = [("one", "", "#[test]\nfn fine() {}\n"), ("two", "", reads)];
    write_workspace(root, &crates);
    write(root, ".gitignore", "target/\n");
    write(root, "data/x.txt", "one");
    generate_lockfile(root);
    commit(root, "a suite that names a file for its part");
    sample
}

/// Else the gate would pass over the package that reads the file, where a plain run is red.
#[test]
fn a_file_that_only_the_suite_names_runs_every_package_of_its_part() {
    let sample = suite_with_a_data_file();
    let root = sample.dir.path();
    let run = |args: &[&str]| {
        let (report, exit) = json_with(&sample, args, &[LIGHT_JOBS]);
        let rung = match args {
            ["gate", ..] => report["rungs"][2]["details"].clone(),
            _ => report,
        };
        (exit, rung["cases"]["selected"].clone(), rung)
    };
    let (exit, cases, report) = run(&["run"]);
    assert_eq!((exit, cases), (0, 2.into()), "{report}");

    // A change of one package alone still runs the tests of that package alone.
    write(root, "one/src/lib.rs", "#[test]\nfn still_fine() {}\n");
    let (exit, cases, report) = run(&["run", "--changed", "HEAD"]);
    assert_eq!((exit, cases), (0, 1.into()), "{report}");

    write(root, "data/x.txt", "two");
    let changed: [&[&str]; 3] = [
        &["gate", "--max-memory", "3GiB"],
        &["run", "--changed", "HEAD"],
        &["run"],
    ];
    for args in changed.into_iter().skip(usize::from(guard_off())) {
        let (exit, cases, report) = run(args);
        assert_eq!((exit, cases), (1, 2.into()), "{args:?}: {report}");
    }
}

pub(super) fn scoped_workspace() -> Sample {
    scoped_workspace_in(Sample::new())
}

pub(super) fn scoped_workspace_in(sample: Sample) -> Sample {
    let sample = workspace_in(sample);
    let root = sample.dir.path();
    write(root, "provider/src/lib.rs", "pub fn value() -> u8 { 1 }\n");
    fs::write(
        root.join("independent/src/lib.rs"),
        "#[test]\nfn full_workspace_only() { panic!(\"independent test not selected\"); }\n",
    )
    .unwrap();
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
    crate::common::write_project(
        root.join("fastgate.toml"),
        "[boundary.lane-workspace]\npaths = ['**/*.rs', 'Cargo.toml']\n[target.workspace]\nrunner = 'rust'\nboundary = 'lane-workspace'\n",
    )
    .unwrap();
    commit(root, "built-in Rust workspace");
    sample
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
