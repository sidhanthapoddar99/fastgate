//! A folder in a list of paths, which means everything below it.

use super::Project;
use fastgate_workspace::boundary::{Owners, Scope, Tracking};

const FILES: [&str; 7] = [
    "web/app/src/a.test.ts",
    "web/app/src/a.ts",
    "web/app/gen/g.test.ts",
    "web/v1.0/src/b.test.ts",
    "web/v1.0/src/b.ts",
    "web/c.test.ts",
    "other/d.test.ts",
];

/// What the boundary `web` with these lists has: each check with its words, and each file that
/// belongs to it.
fn shape(paths: &str, files: &str) -> String {
    let text = format!(
        "language: typescript\npaths: {paths}\nformat: false\ntypecheck: false\n\
         test: {{ unit: {{ files: {files} }} }}\n"
    );
    let tools = r#"{ "devDependencies": { "vitest": "3.0.0", "oxlint": "1.0.0" } }"#;
    let mut all = vec![
        (".fastgate/boundaries/web.yaml", text.as_str()),
        ("web/app/package.json", tools),
        ("web/v1.0/package.json", tools),
        ("package.json", tools),
    ];
    all.extend(FILES.map(|path| (path, "")));
    let loaded = Project::new(&all).loaded();
    let project = &loaded.project;
    let checks = project.target.iter().map(|(name, target)| {
        let paths = target.value.paths.iter().map(|at| at.value.as_str());
        let cwd = target.value.cwd.as_ref().map(|at| at.value.as_str());
        format!("{name} in {cwd:?}: {:?}", paths.collect::<Vec<_>>())
    });
    let checks: Vec<_> = checks.collect();
    let owners = Owners::new(project).expect("good globs");
    let test = project.target.keys().find(|name| name.contains("unit"));
    let scope = test.map(|name| Scope::new(project, name).expect("good globs"));
    let held = FILES.into_iter().filter(|path| {
        let owned = owners.owns(path);
        let counts = |scope: &Scope| scope.matches(path, Tracking::Tracked);
        assert!(scope.iter().all(|scope| counts(scope) == owned), "{path}");
        owned
    });
    format!("{checks:#?} {:#?}", held.collect::<Vec<_>>())
}

#[test]
fn a_folder_in_paths_and_files_means_everything_below_it() {
    let all = "['web/**']";
    for (paths, files, same) in [
        ("[web/app]", "[]", ("['web/app/**']", "[]")),
        ("[web/app/]", "[]", ("['web/app/**']", "[]")),
        ("[web/v1.0]", "[]", ("['web/v1.0/**']", "[]")),
        ("['web/{app,v1.0}']", "[]", ("['web/{app,v1.0}/**']", "[]")),
        ("['web/*/']", "[]", ("['web/*/**']", "[]")),
        (
            "[web, '!web/app/gen']",
            "[]",
            ("['web/**', '!web/app/gen/**']", "[]"),
        ),
        (
            "[web, '!web/v1.0/']",
            "[]",
            ("['web/**', '!web/v1.0/**']", "[]"),
        ),
        ("[web, '!**/gen']", "[]", ("['web/**', '!**/gen/**']", "[]")),
        (all, "[web/app]", (all, "['web/app/**']")),
        (all, "[web/v1.0/]", (all, "['web/v1.0/**']")),
        (
            all,
            "[web/app, '!web/app/gen']",
            (all, "['web/app/**', '!web/app/gen/**']"),
        ),
        (
            all,
            "[web/app, '!web/app/gen/']",
            (all, "['web/app/**', '!web/app/gen/**']"),
        ),
    ] {
        assert_eq!(
            shape(paths, files),
            shape(same.0, same.1),
            "{paths} {files}"
        );
    }
    let one = shape("[web/app/src/a.test.ts]", "[]");
    assert!(one.contains("a.test.ts") && !one.contains("a.ts"), "{one}");
}

/// A bad entry is told once, and an entry of `files` out of reach by the name that stands there.
#[test]
fn a_fault_names_the_folder_as_it_was_written() {
    for (lists, fault) in [
        ("paths: [web//app]", "for `web//app`"),
        (
            "paths: [web]\ntest: { unit: { files: [other] } }",
            "`other` is not in this",
        ),
        (
            "paths: [web]\ntest: { unit: { files: [other/] } }",
            "`other` is not in this",
        ),
        (
            "paths: [web]\ntest: { unit: { files: [other/v1.0] } }",
            "`other/v1.0` is not",
        ),
    ] {
        let text = format!("language: typescript\n{lists}\n");
        let tools = r#"{ "devDependencies": { "vitest": "3.0.0" } }"#;
        let project = Project::new(&[
            (".fastgate/boundaries/web.yaml", &text),
            ("package.json", tools),
            ("web/app/a.test.ts", ""),
            ("other/v1.0/d.test.ts", ""),
        ]);
        let faults = project.faults();
        assert!(
            matches!(&faults[..], [one] if one.contains(fault)),
            "{lists}: {faults:#?}"
        );
    }
}
