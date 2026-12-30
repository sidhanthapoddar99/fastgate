//! Which services a group gets when the top of its boundary names some too.

use super::Project;

#[test]
fn each_test_requires_a_separate_launch_when_the_config_is_read() {
    let service = "services:\n  s: { run: [serve], refresh: [copy], cleanup: [stop], reads: [] }\n";
    let needs = "resources: [{ db.s: { refresh: each-test } }]";
    for (head, options) in [
        ("language: rust\ntest:", "programs: [doc], "),
        ("language: go\nroot: [a, b]\ntest:", ""),
        ("language: python\ntest:", "split: true, "),
        ("language: python\ntest:", "split: false, "),
        ("language: javascript\ntest:", "tool: vitest, "),
        ("language: javascript\ntest:", "tool: jest, "),
        ("language: javascript\ntest:", "tool: bun, "),
        ("language: c\ntest:", ""),
        ("language: csharp\ntest:", ""),
        ("custom:", "type: test, run: [check], reads: [], "),
    ] {
        let boundary = format!("paths: ['**']\n{head}\n  unit: {{ {options}{needs} }}\n");
        let project = Project::new(&[
            (".fastgate/boundaries/api.yaml", &boundary),
            (".fastgate/resources/db.yaml", service),
            ("Cargo.toml", "[package]\nname = 'api'\nversion = '0.1.0'\n"),
            ("a/go.mod", "module example.com/a\n"),
            ("b/go.mod", "module example.com/b\n"),
            ("test_one.py", ""),
            ("one.test.js", ""),
        ]);
        let faults = project.load().err().unwrap_or_default();
        let why = "each test cannot get its own copy of `db.s`";
        assert!(
            faults
                .iter()
                .any(|d| d.code.id == "FG2013" && d.cause.contains(why)),
            "{boundary}{faults:?}"
        );
    }
}

/// An entry can name one service or a whole file. A service that the top and the group both name comes
/// once, with the options of the group.
#[test]
fn the_group_says_how_it_uses_a_service_that_the_top_names_too() {
    let service = "refresh: { run: [again] }, run: [serve], args: { size: small }";
    let one = format!("services:\n  s: {{ {service}, export: [P] }}\n");
    let silent = format!("services:\n  s: {{ {service} }}\n");
    let two = format!("{one}  t: {{ {service}, args: {{ size: small, only: a }}, export: [Q] }}\n");
    let two = two.replace("args: { size: small }, args", "args");
    for (services, top, group, want) in [
        (&one, "db", "db.s: { refresh: true }", &["db.s refresh"][..]),
        (&one, "db.s", "db: { at-once: 2 }", &["db.s at-once=2"]),
        (&one, "db: { refresh: true }", "db.s", &["db.s"]),
        (&one, "db.s", "db.s: { refresh: true }", &["db.s refresh"]),
        (&silent, "db", "db.s: { refresh: true }", &["db.s refresh"]),
        (
            &two,
            "db",
            "db.s: { refresh: true }",
            &["db.t", "db.s refresh"],
        ),
        (
            &two,
            "db: { args: { size: big, only: b } }",
            "db.t",
            &["db.s (size=big)", "db.t"],
        ),
        (&two, "db.s", "db.t", &["db.s", "db.t"]),
    ] {
        let entry = |at: &str| match at.contains(':') {
            true => format!("[{{ {at} }}]"),
            false => format!("[{at}]"),
        };
        let boundary = format!(
            "paths: [api/**]\nlanguage: python\nresources: {}\ntest:\n  \
             unit: {{ tool: pytest, resources: {} }}\n",
            entry(top),
            entry(group)
        );
        let project = Project::new(&[
            (".fastgate/boundaries/api.yaml", &boundary),
            (".fastgate/resources/db.yaml", services),
            ("api/test_one.py", ""),
        ]);
        let loaded = project.loaded();
        let used = loaded.project.target["api.unit"].value.resources.as_deref();
        let used: Vec<_> = used.into_iter().flatten().map(|at| &at.value).collect();
        assert_eq!(used, want, "{top}, then {group}");
    }
}

/// An `arg` that no service of the file has is still told.
#[test]
fn an_unknown_arg_at_the_top_stays_a_fault_beside_the_group_s_own_entry() {
    let faults = Project::new(&[
        (
            ".fastgate/boundaries/api.yaml",
            "paths: [api/**]\nlanguage: python\nresources: [{ db: { args: { sise: big } } }]\n\
             test:\n  unit: { tool: pytest, resources: [db.s] }\n",
        ),
        (
            ".fastgate/resources/db.yaml",
            "services:\n  s: { run: [one] }\n  t: { run: [two] }\n",
        ),
        ("api/test_one.py", ""),
    ])
    .faults();
    assert!(
        faults.iter().any(|at| at.contains("called `sise`")),
        "{faults:#?}"
    );
}
