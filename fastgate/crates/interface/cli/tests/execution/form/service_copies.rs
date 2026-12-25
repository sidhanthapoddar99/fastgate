//! How a service's `refresh` gives each test a copy of its own, one or several with each call.

use super::Project;
use std::collections::BTreeSet;

/// Makes one copy for each call, however many it was asked for.
const COPY: &str = "id=$$.$(od -An -N6 -tx1 /dev/urandom | tr -d ' ')\n\
                    echo \"asked ${FASTGATE_COPIES:-one}\" >> NOTES/log\n\
                    echo \"$1=$id\" >> \"$FASTGATE_ENV${FASTGATE_COPIES:+.1}\"\n\
                    echo \"made $id\" >> NOTES/log\n";
const NOTE: &str = "echo \"$1 $COPY\" >> NOTES/log\n";
const TESTS: usize = 6;

fn project(refresh: &str) -> Project {
    let service = format!(
        "services:\n  s:\n    refresh: {{ {refresh}, cleanup: [sh, note, ended] }}\n    \
         reads: []\n    export: [COPY]\n"
    );
    let mut files = vec![
        (".fastgate/fastgate.yaml", ""),
        (".fastgate/resources/db.yaml", &service),
        (
            ".fastgate/boundaries/api.yaml",
            "paths: [api/**]\ncustom:\n  t:\n    type: test\n    run: [sh, note, used, '{file}']\n    \
             each: ['api/*.case']\n    reads: []\n    \
             resources: [db.s: { refresh: each-test }]\n",
        ),
        ("copy", COPY),
        ("note", NOTE),
    ];
    let cases: Vec<_> = (0..TESTS).map(|case| format!("api/{case}.case")).collect();
    files.extend(cases.iter().map(|case| (case.as_str(), "1")));
    Project::new(&files)
}

#[test]
fn a_copy_serves_one_test_and_is_ended_however_many_a_call_makes() {
    for (several, asked) in [("", "one"), (", several: true", "")] {
        let project = project(&format!("run: [sh, copy, COPY]{several}"));
        let (report, exit) = project.ask(&["run", "api.t"]);
        assert_eq!(exit, 0, "{report:#}");
        let noted = project.noted();
        let of = |what: &str| -> Vec<_> {
            let lines = noted.iter().filter_map(|line| line.strip_prefix(what));
            lines.map(str::to_owned).collect()
        };
        let set = |what: &str| of(what).into_iter().collect::<BTreeSet<_>>();
        assert_eq!(
            (of("used ").len(), set("used ").len()),
            (TESTS, TESTS),
            "{noted:?}"
        );
        assert!(set("used ").is_subset(&set("made ")), "{noted:?}");
        assert_eq!(
            set("ended "),
            set("made "),
            "used or not, each one ends: {noted:?}"
        );
        assert_eq!(of("ended ").len(), of("made ").len(), "and once: {noted:?}");
        let calls = of("asked ");
        assert!(
            calls
                .iter()
                .all(|call| call == asked || asked.is_empty() && call != "one")
        );
    }
}

#[test]
fn a_copy_without_an_exported_name_stops_the_tests_and_names_it() {
    let project = project("run: [sh, copy, OTHER], several: true");
    let (report, exit) = project.ask(&["run", "api.t"]);
    let why = "`COPY` stands in `export` of `db.s`, and no command set it";
    assert!(
        exit == 3 && report.to_string().contains(why),
        "{exit}: {report:#}"
    );
    assert!(!project.noted().iter().any(|line| line.starts_with("used ")));
}

/// A service at a fixed place is set back where it stands, so its `refresh` has nothing to write.
#[test]
fn a_refresh_that_writes_no_variable_is_cleaned_up_too() {
    let service = "services:\n  s:\n    reads: []\n    env: { COPY: fixed }\n    export: [COPY]\n    \
                   refresh: { run: [sh, note, reset], cleanup: [sh, note, ended] }\n";
    for fresh in ["true", "each-test"] {
        let boundary = format!(
            "paths: [api/**]\ncustom:\n  t:\n    type: test\n    run: [sh, note, used, '{{file}}']\n    \
             each: [api/*]\n    reads: []\n    resources: [db.s: {{ refresh: {fresh} }}]\n"
        );
        let project = Project::new(&[
            (".fastgate/fastgate.yaml", ""),
            (".fastgate/resources/db.yaml", service),
            (".fastgate/boundaries/api.yaml", &boundary),
            ("api/code", "1"),
            ("note", NOTE),
        ]);
        let (report, exit) = project.ask(&["run", "api.t"]);
        assert_eq!(exit, 0, "{fresh}: {report:#}");
        let noted = project.noted();
        let count = |word: &str| noted.iter().filter(|line| line.starts_with(word)).count();
        assert_eq!(
            (count("used"), count("ended")),
            (1, count("reset")),
            "{fresh}: {noted:?}"
        );
    }
}
