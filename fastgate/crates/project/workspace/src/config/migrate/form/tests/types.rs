//! A type check of TypeScript looks at the same projects as before.

use super::super::steps;
use super::{of, project, text};

const ONLY: &str = "{\"files\": [], \"references\": [{\"path\": \"./tsconfig.app.json\"}, \
                    {\"path\": \"./tsconfig.node.json\"}]}";

/// The old boundary `web` with a type check for each of `projects`, `""` for the one that tsc finds.
fn web(projects: &[&str]) -> String {
    let mut text = "paths = [\"web/**\"]\n".to_owned();
    for (at, file) in projects.iter().enumerate() {
        text += &format!(
            "\n[target.types-{at}]\nrunner = \"tsc\"\nrung = \"typecheck\"\nversion = \"7.1.2\"\n\
             root = \"web\"\n"
        );
        if !file.is_empty() {
            text += &format!("project-file = \"{file}\"\n");
        }
    }
    text
}

#[test]
fn a_type_check_names_its_projects_only_when_fastgate_would_take_others() {
    let (app, node) = ("tsconfig.app.json", "tsconfig.node.json");
    let both = "project: [web/tsconfig.json, web/tsconfig.node.json]";
    for (main, projects, wanted) in [
        (ONLY, &[app, node][..], None),
        (ONLY, &[app], Some("project: web/tsconfig.app.json")),
        ("{}", &[""], None),
        ("{}", &["tsconfig.json"], None),
        ("{}", &["", node], Some(both)),
    ] {
        let files = [
            ("fastgate.toml", ""),
            (".fastgate/boundaries/web.toml", &web(projects)),
            ("web/package.json", "{}"),
            ("web/src/main.ts", ""),
            ("web/tsconfig.json", main),
            ("web/tsconfig.app.json", "{}"),
            ("web/tsconfig.node.json", "{}"),
        ];
        let form = of(&files);
        let page = text(&form, ".fastgate/boundaries/web.yaml");
        assert_eq!(page.contains("project:"), wanted.is_some(), "{page}");
        assert!(page.contains(wanted.unwrap_or_default()), "{page}");

        let folder = project(&files);
        let moved = steps::project(folder.path(), steps::Step::Show).expect("a new form");
        assert_eq!(moved.faults, [], "{page}");
        // Each old check has one new one of its own.
        assert_eq!(moved.checks.len(), projects.len(), "{:?}", moved.checks);
        for check in &moved.checks {
            assert!(check.old.is_some() && check.new.len() == 1, "{check:?}");
        }
    }
}
