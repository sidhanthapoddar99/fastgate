//! A boundary with groups of its own: a test that none of them takes is named.

use super::{Project, write};

/// What a load says of the tests that nothing runs, for a boundary `api` with these groups.
fn told(groups: &str, more: &[(&str, &str)]) -> Vec<String> {
    let text = format!(
        "language: python\npaths: [api/**]\nlint: false\nformat: false\ntypecheck: false\n{groups}"
    );
    let mut files = vec![
        (".fastgate/boundaries/api.yaml", text.as_str()),
        ("pytest.ini", ""),
        ("api/unit/test_a.py", ""),
        ("api/unit/helper.py", ""),
        ("api/other/test_b.py", ""),
    ];
    files.extend(more);
    let loaded = Project::new(&files).loaded();
    let own = loaded
        .warnings
        .iter()
        .filter(|warning| warning.code.id == "FG2069");
    own.map(|warning| warning.cause.clone()).collect()
}

const UNIT: &str = "test: { unit: { files: [api/unit/**] } }\n";
const OFF: (&str, &str) = (
    ".fastgate/boundaries/slow.yaml",
    "language: python\npaths: [api/other/**]\nlint: false\nformat: false\ntypecheck: false\n\
     test: false\n",
);
const COMMAND: (&str, &str) = (
    ".fastgate/boundaries/e2e.yaml",
    "paths: ['**/test_b.py']\ncustom:\n  e2e: { type: test, when: asked, run: [make, e2e] }\n",
);
const CLOSER: (&str, &str) = (
    ".fastgate/boundaries/data.yaml",
    "paths: [api/other/**]\ncustom:\n  look: { type: check, run: [look] }\n",
);
const WIDER: (&str, &str) = (
    ".fastgate/boundaries/data.yaml",
    "paths: ['**']\ncustom:\n  look: { type: check, run: [look] }\n",
);
const OTHERS: (&str, &str) = (
    ".fastgate/boundaries/e2e.yaml",
    "language: python\npaths: [e2e/**]\nuses: [api]\nlint: false\nformat: false\n\
     typecheck: false\ntest: { all: { files: [api/other/**] } }\n",
);

#[test]
fn a_test_that_no_group_takes_is_named() {
    let names = (
        "pytest.ini",
        "[pytest]\npython_files = test_*.py check_*.py\n",
    );
    let checks = [
        names,
        ("api/unit/check_c.py", ""),
        ("api/other/check_d.py", ""),
    ];
    for (what, groups, more, named) in [
        ("a folder", UNIT, &[][..], &["api/other/test_b.py"][..]),
        (
            "one file",
            "test: { unit: { files: [api/other/test_b.py] } }\n",
            &[],
            &["api/unit/test_a.py"],
        ),
        (
            "own names",
            UNIT,
            &checks,
            &["api/other/check_d.py", "api/other/test_b.py"],
        ),
        (
            "a root",
            "test: { unit: { root: api/unit } }\n",
            &[],
            &["api/other/test_b.py"],
        ),
        ("all of them", "test: { unit: { when: asked } }\n", &[], &[]),
        (
            "a second group",
            "test: { unit: { files: [api/unit] }, slow: { files: [api/other], when: asked } }\n",
            &[],
            &[],
        ),
        ("another boundary's group", UNIT, &[OTHERS], &[]),
        ("another boundary's `test: false`", UNIT, &[OFF], &[]),
        ("another boundary's own command", UNIT, &[COMMAND], &[]),
        (
            "a boundary that holds it more closely",
            UNIT,
            &[CLOSER],
            &[],
        ),
        (
            "a boundary that holds it less closely",
            UNIT,
            &[WIDER],
            &["api/other/test_b.py"],
        ),
        (
            "a command of one's own",
            "test: { unit: { files: [api/unit] } }\ncustom: { all: { type: test, run: [make] } }\n",
            &[],
            &[],
        ),
    ] {
        let told = told(groups, more);
        assert_eq!(
            told.len(),
            usize::from(!named.is_empty()),
            "{what}: {told:?}"
        );
        let names = named
            .iter()
            .all(|name| told[0].contains(&format!("`{name}`")));
        assert!(names, "{what}: {told:?}");
    }
}

/// The tests run in a copy that a recipe makes, where nobody can tell which file is which.
#[test]
fn a_group_that_runs_in_a_copy_leaves_nothing_to_say() {
    let copy = (
        ".fastgate/recipes/copy.yaml",
        "run: [cp, -r, api, target/copy]\nreads: [api/**]\nwrites: [target/copy/**]\n",
    );
    let told = told(
        "test: { unit: { root: target/copy, recipes: [copy] } }\n",
        &[copy],
    );
    assert_eq!(told, Vec::<String>::new());
}

/// Every folder that a load lists costs each run time, and a new file in one makes the config count
/// as another.
#[test]
fn a_group_that_runs_all_of_a_folder_needs_no_look_at_its_files() {
    let api = "language: python\npaths: [api/**]\nroot: api\nlint: false\nformat: false\n\
               typecheck: false\n";
    for (group, looks) in [("{}", false), ("{ files: [api/unit] }", true)] {
        let text = format!("{api}test: {{ unit: {group} }}\n");
        let files = [
            (".fastgate/boundaries/api.yaml", text.as_str()),
            ("api/pytest.ini", ""),
            ("api/unit/test_a.py", ""),
            ("api/zoo/deep/helper.py", ""),
        ];
        let project = Project::new(&files);
        let loaded = project.loaded();
        write(project.root.path(), &[("api/zoo/deep/notes.txt", "")]);
        assert_eq!(loaded.unchanged(), !looks, "{group}");
    }
}

#[test]
fn a_rust_package_left_out_of_every_group_is_named_once() {
    let all = "language: rust\npaths: ['**']\ntest: { unit: { packages: [a] } }\n";
    let root = "[workspace]\nmembers = ['a', 'b']\nresolver = '2'\n";
    let warnings = |other: &str| {
        let files = [
            ("Cargo.toml", root),
            ("a/Cargo.toml", "[package]\nname = 'a'\nversion = '0.1.0'\n"),
            ("b/Cargo.toml", "[package]\nname = 'b'\nversion = '0.1.0'\n"),
            ("a/src/lib.rs", "#[test] fn one() {}\n"),
            ("b/src/lib.rs", "#[test] fn two() {}\n"),
            (".fastgate/boundaries/all.yaml", all),
            (".fastgate/boundaries/other.yaml", other),
        ];
        Project::new(&files)
            .loaded()
            .warnings
            .into_iter()
            .filter(|warning| warning.code.id == "FG2069")
            .map(|warning| warning.cause)
            .collect::<Vec<_>>()
    };
    let left = warnings("paths: [docs/**]\n");
    assert_eq!(left.len(), 1, "{left:?}");
    assert!(left[0].contains("package `b`"), "{left:?}");
    let other = "language: rust\npaths: [b/**]\ntest: { slow: { packages: [b], when: asked } }\n";
    assert!(warnings(other).is_empty());
    assert!(warnings("language: rust\npaths: [b/**]\ntest: false\n").is_empty());
}

#[test]
fn restricted_vitest_groups_say_when_imported_names_hide_coverage() {
    let settings =
        "import { names } from './patterns'; export default { test: { include: names } };";
    let group = "language: typescript\npaths: [src/**]\nlint: false\nformat: false\n\
                 typecheck: false\ntest: { unit: { files: [src/unit] } }\n";
    let loaded = Project::new(&[
        (".fastgate/boundaries/web.yaml", group),
        ("package.json", r#"{"devDependencies":{"vitest":"1"}}"#),
        ("vitest.config.ts", settings),
        ("patterns.ts", "export const names = ['**/*.check.ts'];"),
        ("src/unit/a.test.ts", ""),
        ("src/other/b.check.ts", ""),
    ])
    .loaded();
    assert!(
        loaded.warnings.iter().any(|d| {
            d.code.id == "FG2069"
                && d.cause.contains("vitest.config.ts")
                && d.cause.contains("include")
        }),
        "{:?}",
        loaded.warnings
    );
}

/// The same package belongs to two independent manifests. A selector in
/// one is no reason to report it covered in the other.
#[test]
fn a_package_with_a_version_is_covered_only_in_the_selected_workspace() {
    let package = "[package]\nname = 'app'\nversion = '0.1.0'\n";
    let workspace = "[workspace]\nmembers = ['app', 'lib']\n";
    for (spec, count) in [
        ("app", 1),
        ("app@0.1.0", 1),
        ("app@0.1", 1),
        ("app@0", 1),
        ("app@0.2.0", 2),
    ] {
        let one = format!(
            "language: rust\nroot: one\npaths: [one/**]\ntest: {{ unit: {{ packages: ['{spec}'] }} }}\n"
        );
        let two =
            "language: rust\nroot: two\npaths: [two/**]\ntest: { unit: { packages: [lib] } }\n";
        let project = Project::new(&[
            ("one/Cargo.toml", package),
            ("one/src/lib.rs", ""),
            ("two/Cargo.toml", workspace),
            ("two/app/Cargo.toml", package),
            ("two/app/src/lib.rs", ""),
            (
                "two/lib/Cargo.toml",
                "[package]\nname='lib'\nversion='0.1.0'\n",
            ),
            ("two/lib/src/lib.rs", ""),
            (".fastgate/boundaries/one.yaml", &one),
            (".fastgate/boundaries/two.yaml", two),
        ]);
        let missing: Vec<_> = project
            .loaded()
            .warnings
            .into_iter()
            .filter(|d| d.code.id == "FG2069")
            .map(|d| d.cause)
            .collect();
        assert_eq!(missing.len(), count, "{spec}: {missing:?}");
        assert!(
            missing
                .iter()
                .any(|line| line.contains("of `two` selects Rust package `app`")),
            "{missing:?}"
        );
    }
}

#[test]
fn a_package_version_selects_the_right_root_when_two_packages_share_a_name() {
    let groups = "language: rust\nroot: [one, two]\npaths: [one/**, two/**]\n\
                  lint: false\nformat: false\ntypecheck: false\n\
                  test: { unit: { packages: ['app@0.1'] } }\n";
    let one = "[workspace.package]\nversion = '0.1.0'\n[package]\nname = 'app'\nversion.workspace = true\n";
    let two = "[package]\nname = 'app'\nversion = '0.10.0'\n";
    let project = Project::new(&[
        ("one/Cargo.toml", one),
        ("one/src/lib.rs", ""),
        ("two/Cargo.toml", two),
        ("two/src/lib.rs", ""),
        (".fastgate/boundaries/all.yaml", groups),
    ]);
    let loaded = project.loaded();
    let manifests: Vec<_> = loaded
        .config
        .runs
        .values()
        .filter_map(|run| {
            let fastgate_workspace::config::RunKind::Rust(test) = &run.kind else {
                return None;
            };
            Some(&test.build.manifest_declared)
        })
        .collect();
    assert_eq!(manifests, [&project.root.path().join("one/Cargo.toml")]);
    assert_eq!(
        loaded
            .warnings
            .iter()
            .filter(|d| d.code.id == "FG2069")
            .count(),
        1
    );
}
