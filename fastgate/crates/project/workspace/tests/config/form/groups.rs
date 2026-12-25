//! Which files a group of tests gets, and where its tests run.

use super::{MAIN, Project};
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
    Project::new(&[WEB, TEST, E2E, COPY, VIEW, editor, panel, boundary]).loaded()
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
