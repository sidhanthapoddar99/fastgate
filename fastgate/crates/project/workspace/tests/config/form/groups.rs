//! Which files a group of tests gets, and where its tests run.

use super::Project;
use fastgate_workspace::config::Loaded;

const WEB: (&str, &str) = (
    "web/app/package.json",
    r#"{ "devDependencies": { "vitest": "3.0.0" } }"#,
);
const TEST: (&str, &str) = ("web/app/src/a.test.ts", "test('a', () => {})\n");
const E2E: (&str, &str) = ("web/e2e/b.test.ts", "test('b', () => {})\n");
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
    Project::new(&[WEB, TEST, E2E, COPY, editor, panel, boundary]).loaded()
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
