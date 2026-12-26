//! Which files a group of tests gets, and where its tests run.

use super::{MAIN, Project, names};
use fastgate_workspace::config::Loaded;

const WEB: (&str, &str) = (
    "web/app/package.json",
    r#"{ "devDependencies": { "vitest": "3.0.0" } }"#,
);
const TEST: (&str, &str) = ("web/app/src/a.test.ts", "test('a', () => {})\n");
const E2E: (&str, &str) = ("web/e2e/b.test.ts", "test('b', () => {})\n");
/// It waits for the copy, and makes something else.
const VIEW: (&str, &str) = (
    ".fastgate/recipes/view.yaml",
    "recipes: [copy]\nrun: [touch, target/view]\nwrites: [target/view]\n",
);
/// It does not say what it makes.
const SILENT: (&str, &str) = (".fastgate/recipes/silent.yaml", "run: [make, web]\n");
const COPY: (&str, &str) = (
    ".fastgate/recipes/copy.yaml",
    "run: [cp, -r, web/app, target/copy]\nreads: [web/app/**]\nwrites: [target/copy/**]\n",
);

fn boundary(root: &str, group: &str) -> Loaded {
    let text = format!(
        "language: typescript\npaths: [web/**]\nroot: {root}\nlint: false\ntypecheck: false\n\
         test:\n  unit: {group}\n"
    );
    let boundary = (".fastgate/boundaries/web.yaml", text.as_str());
    let editor = ("web/app/src/editor/c.test.ts", "test('c', () => {})\n");
    let panel = ("web/app/src/panel/d.test.ts", "test('d', () => {})\n");
    Project::new(&[WEB, TEST, E2E, COPY, VIEW, SILENT, editor, panel, boundary]).loaded()
}

#[test]
fn a_group_gets_its_files_as_the_folder_where_it_runs_names_them() {
    let copy = "{ root: target/copy/web/app, recipes: [copy], files: [web/app/src/a.test.ts] }";
    for (group, cwd, files) in [
        ("{}", "web/app", vec![]),
        ("{ root: . }", "", vec!["web"]),
        ("{ root: ./ }", "", vec!["web"]),
        (
            "{ root: ., files: [web/app/src/a.test.ts] }",
            "",
            vec!["web/app/src/a.test.ts"],
        ),
        (copy, "target/copy/web/app", vec!["src/a.test.ts"]),
        (
            "{ root: target/copy/web/app, recipes: [copy] }",
            "target/copy/web/app",
            vec![],
        ),
        (
            "{ root: target/copy/web/app, recipes: [view] }",
            "target/copy/web/app",
            vec![],
        ),
        (
            "{ root: target/web, recipes: [silent], files: [target/web/src] }",
            "target/web",
            vec!["src"],
        ),
        (
            "{ recipes: [copy], root: ., files: [target/copy/made.test.ts] }",
            "",
            vec!["target/copy/made.test.ts"],
        ),
        (
            "{ root: web/e2e, files: [web/e2e/b.test.ts] }",
            "web/e2e",
            vec!["b.test.ts"],
        ),
        (
            "{ files: [\"web/app/src/{editor,panel}\"] }",
            "web/app",
            vec!["src/editor", "src/panel"],
        ),
    ] {
        let loaded = boundary("web/app", group);
        let target = &loaded.project.target["web.unit"].value;
        let paths: Vec<&str> = target.paths.iter().map(|at| at.value.as_str()).collect();
        let at = target.cwd.as_ref().map_or("", |at| at.value.as_str());
        assert_eq!((at, paths), (cwd, files), "{group}");
    }
}

/// A line of the boundary that names a variable of a service is for the checks with that service.
#[test]
fn a_line_that_names_a_service_reaches_the_checks_that_use_it() {
    let data = "services:\n  store: { run: [store], env: { URL: here }, export: [URL] }\n";
    let project = |env: &str| {
        let text = format!(
            "paths: [web/**]\nenv: {env}\ncustom:\n  \
             with: {{ type: test, run: [a], resources: [data.store] }}\n  \
             without: {{ type: test, run: [b] }}\n"
        );
        Project::new(&[
            (".fastgate/resources/data.yaml", data),
            (".fastgate/boundaries/web.yaml", &text),
        ])
    };
    let loaded = project("{ A: a, B: \"{URL}?x\" }").loaded();
    let keys = |name: &str| {
        let def = &loaded.project.target[name].value;
        let keys = def.env.keys().chain(def.resource_env.keys());
        keys.cloned().collect::<Vec<_>>()
    };
    assert_eq!(keys("web.without"), ["A"]);
    assert!(keys("web.with").contains(&"B".to_owned()));
    let faults = project("{ B: \"{NOBODY}\" }").faults();
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert!(
        faults[0].contains("web.yaml:2") && faults[0].contains("{NOBODY}"),
        "{faults:?}"
    );
}

#[test]
fn an_empty_wrap_keeps_the_outer_one_away() {
    let boundary = |name: &str, wrap: &str| {
        let text = format!(
            "paths: [{name}/**]\n{wrap}custom:\n  as: {{ type: test, run: [a] }}\n  \
             bare: {{ type: test, run: [a], wrap: [] }}\n  \
             own: {{ type: test, run: [a], wrap: [own] }}\n"
        );
        (format!(".fastgate/boundaries/{name}.yaml"), text)
    };
    let files = [
        (MAIN.to_owned(), "checks: { wrap: [all] }\n".to_owned()),
        boundary("one", ""),
        boundary("two", "wrap: []\n"),
    ];
    let files: Vec<_> = files.iter().map(|(at, text)| (&**at, &**text)).collect();
    let loaded = Project::new(&files).loaded();
    let wrap = |name: &str| {
        let wrap = loaded.project.target[name].value.wrap.as_ref();
        wrap.map_or(String::new(), |wrap| wrap.value.join(" "))
    };
    let names = ["one.as", "one.bare", "one.own", "two.as", "two.own"];
    assert_eq!(names.map(wrap), ["all", "", "own", "", "own"]);
}

/// A boundary with two projects, each with a group that says where it runs.
#[test]
fn a_group_with_a_root_is_one_check_of_the_project_there() {
    let package =
        |name: &str| format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n\n[workspace]\n");
    let (lib, user) = (package("lib"), package("user"));
    let text = "language: rust\npaths: [lib/**]\nroot: [lib, lib/tests/user]\nlint: false\n\
                format: false\ntypecheck: false\ntest:\n  unit: { root: lib }\n  user: { root: lib/tests/user }\n  \
                top: { root: . }\n  named: { root: lib, packages: [user] }\n";
    let loaded = Project::new(&[
        ("lib/Cargo.toml", &lib),
        ("lib/src/lib.rs", ""),
        ("lib/tests/user/Cargo.toml", &user),
        ("lib/tests/user/src/lib.rs", ""),
        (".fastgate/boundaries/api.yaml", text),
    ])
    .loaded();
    let packages = |name: &str| {
        let target = &loaded.project.target[name].value;
        let packages = target.packages.iter().map(|at| at.value.as_str());
        packages.collect::<Vec<_>>().join(" ")
    };
    // A folder above both projects belongs to each of them.
    let top = ["api.top", "api.top-lib", "api.top-lib-tests-user"];
    let all = [&["api.named"], &top[..], &["api.unit", "api.user"]].concat();
    assert_eq!(names(&loaded), all);
    assert_eq!(packages("api.unit"), "lib");
    assert_eq!(packages("api.user"), "user");
    assert_eq!(packages("api.named"), "user");
}

/// A pass counts the files of the boundary and of those that it uses. A test out of their reach
/// would keep its old pass after an edit, so it is no part of a group.
#[test]
fn a_group_runs_the_files_of_a_boundary_that_its_own_one_uses() {
    let project = |uses: &str, files: &str| {
        let split = format!(
            "language: typescript\npaths: [split.ts]\nlint: false\nformat: false\n\
             typecheck: false\nuses: [{uses}]\ntest: {{ pure: {{ root: web/app, files: [{files}] }} }}\n"
        );
        let web = "language: typescript\npaths: [web/**]\ntest: false\n";
        let near = "paths: [near/**]\nuses: [web]\n";
        Project::new(&[
            WEB,
            TEST,
            (".fastgate/boundaries/web.yaml", web),
            (".fastgate/boundaries/near.yaml", near),
            (".fastgate/boundaries/split.yaml", &split),
            ("split.ts", ""),
        ])
    };
    for uses in ["web", "near"] {
        for files in ["web/app/src/a.test.ts", "\"web/app/src/*.test.ts\""] {
            let loaded = project(uses, files).loaded();
            let paths = &loaded.project.target["split.pure"].value.paths;
            assert_eq!(paths[0].value, "src/a.test.ts", "{uses} {files}");
        }
    }
    for files in [
        "web/app/src/a.test.ts",
        "\"web/app/src/*.test.ts\"",
        "web/app",
    ] {
        let faults = project("", files).faults();
        assert_eq!(faults.len(), 1, "{faults:?}");
        assert!(
            faults[0].contains("Add it to `paths`, or its boundary to `uses`"),
            "{files}: {faults:?}"
        );
    }
}

/// The project of a boundary may be a copy that a recipe makes, and then it holds the tests.
#[test]
fn the_project_of_a_boundary_can_be_one_that_a_recipe_makes() {
    for test in ["", "test: { unit: { recipes: [copy] } }\n"] {
        let web = format!(
            "language: typescript\npaths: [web/**]\nroot: target/copy/web/app\nrecipes: [copy]\n\
             lint: false\nformat: false\ntypecheck: false\n{test}"
        );
        let tool = (
            ".fastgate/languages/typescript.yaml",
            "tools: { test: vitest }\n",
        );
        let project = Project::new(&[
            WEB,
            TEST,
            COPY,
            tool,
            (".fastgate/boundaries/web.yaml", &web),
        ]);
        let loaded = project.loaded();
        let target = &loaded.project.target["web.unit"].value;
        assert!(target.paths.is_empty());
        assert_eq!(
            target.cwd.as_ref().map(|at| at.value.as_str()),
            Some("target/copy/web/app")
        );
    }
}

#[test]
fn go_package_paths_start_at_the_groups_working_folder() {
    let text = "language: go\npaths: [module/api/sub/**]\ntest: { unit: { root: module/api } }\n";
    let loaded = Project::new(&[
        ("module/go.mod", "module example.test/work\ngo 1.24\n"),
        ("module/api/sub/a_test.go", "package sub\n"),
        (".fastgate/boundaries/api.yaml", text),
    ])
    .loaded();
    let target = &loaded.project.target["api.unit"].value;
    assert_eq!(target.cwd.as_ref().unwrap().value, "module/api");
    assert_eq!(target.packages[0].value, "./sub/...");
}

#[test]
fn a_rust_group_root_changes_its_manifest_and_leaves_boundary_checks_in_place() {
    let cargo = "[package]\nname = 'sample'\nversion = '0.1.0'\n[workspace]\n";
    let load = |folder: &str| {
        let config = format!(
            "language: rust\npaths: [api/**]\nuses: [other]\ntest:\n  \
             own: {{ packages: [sample] }}\n  peer: {{ root: {folder}, packages: [sample] }}\n"
        );
        Project::new(&[
            (".fastgate/boundaries/api.yaml", &config),
            (".fastgate/boundaries/other.yaml", "paths: [peer/**]\n"),
            ("api/Cargo.toml", cargo),
            ("api/src/lib.rs", ""),
            ("peer/Cargo.toml", cargo),
            ("peer/src/lib.rs", ""),
        ])
        .loaded()
    };
    let (before, after) = (load("api"), load("peer"));
    for kind in ["lint", "format", "typecheck"] {
        let checks = Vec::from_iter(after.checks_for(kind, Some("api")));
        assert_eq!(checks.len(), 1);
        assert_eq!(after.config.checks[checks[0]].unit.root, "api");
    }
    let peer = &after.project.target["api.peer"].value;
    assert_eq!(peer.manifest.as_ref().unwrap().value, "peer/Cargo.toml");
    assert_eq!(before.counted("api.own"), after.counted("api.own"));
    assert_ne!(before.counted("api.peer"), after.counted("api.peer"));
}
