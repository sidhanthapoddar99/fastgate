//! The common web project: its `tsconfig.json` has no files and refers to one project for the app and
//! one for the settings of its build tool. Two lines are enough to check the types of both.

use super::Project;

const TWO_LINES: &str = "language: typescript\npaths: [web/**]\n";
const ONLY: &str = "{ \"files\": [], \"references\": [{ \"path\": \"./tsconfig.app.json\" }, \
                    { \"path\": \"./tsconfig.node.json\" }] }\n";
const APP: &str = "web/src/main.ts";
const BUILD: &str = "web/vite.config.ts";
const GOOD: &str = "export const size: number = 1;\n";
const BAD: &str = "export const size: number = 'one';\n";

/// It takes one file for each project, and none for a project that only refers.
const TSC: &str = r#"
if [ "$1" = "--version" ]; then echo 'Version 7.0.2'; exit 0; fi
all="$*"
case "$all" in *--showConfig*) echo '{"compilerOptions":{}}'; exit 0 ;; esac
case "$all" in
  *tsconfig.app.json*) part=app; file=src/main.ts ;;
  *tsconfig.node.json*) part=node; file=vite.config.ts ;;
  *) exit 0 ;;
esac
case "$all" in *--listFilesOnly*) echo "$PWD/$file"; exit 0 ;; esac
echo "$part" >> NOTES/log
exit=0
if grep -q "'one'" "$file"; then
  echo "$file(1,14): error TS2322: Type 'string' is not assignable to type 'number'."
  exit=1
fi
echo "$PWD/$file"
exit $exit
"#;

fn project(tools: &str, node: &str) -> Project {
    Project::new(&[
        (".fastgate/fastgate.yaml", ""),
        (".fastgate/boundaries/web.yaml", TWO_LINES),
        (".fastgate/languages/typescript.yaml", tools),
        (".gitignore", "node_modules\n"),
        ("web/package.json", "{ \"type\": \"module\" }\n"),
        ("web/tsc", TSC),
        ("web/tsconfig.json", ONLY),
        (
            "web/tsconfig.app.json",
            "{ \"compilerOptions\": { \"types\": [] }, \"include\": [\"src\"] }\n",
        ),
        ("web/tsconfig.node.json", node),
        (APP, GOOD),
        (BUILD, GOOD),
    ])
}

/// The type check of a gate: how it ended, and its report. The project has no test, which the gate
/// asks for too.
fn types(project: &Project, words: &[&str]) -> (String, String) {
    let (report, _) = project.ask(words);
    let rungs = report["rungs"].as_array().expect("rungs");
    let ours = rungs.iter().find(|rung| rung["name"] == "typecheck");
    let ours = ours.expect("a type check");
    let ended = ours["status"].as_str().expect("a status");
    (ended.to_owned(), format!("{ours:#}"))
}

/// The right project is green, and a type error in either part is red under the name of its check.
fn both_parts_are_checked(project: &Project) {
    let (ended, report) = types(project, &["gate", "--all"]);
    assert_eq!(ended, "passed", "{report}");
    for (file, name) in [(APP, "web.typecheck-app"), (BUILD, "web.typecheck-node")] {
        project.write(file, BAD);
        let (ended, report) = types(project, &["gate"]);
        assert_eq!(ended, "failed", "{report}");
        assert!(
            report.contains(name) && report.contains("TS2322"),
            "{report}"
        );
        project.write(file, GOOD);
    }
}

#[test]
fn a_type_error_in_either_project_behind_the_main_one_is_red() {
    let tools = "tools: { typecheck: { name: tsc, version: 7.0.2, run: [sh, ./tsc] } }\n";
    let node = "{ \"include\": [\"vite.config.ts\"] }\n";
    let project = project(tools, node);
    both_parts_are_checked(&project);
    // The settings of each part count for its pass.
    assert_eq!(types(&project, &["gate", "--all"]).0, "passed");
    project.noted();
    assert_eq!(types(&project, &["gate", "--all"]).0, "passed");
    assert_eq!(project.noted(), Vec::<String>::new());
    project.write("web/tsconfig.node.json", &format!("// More.\n{node}"));
    assert_eq!(types(&project, &["gate", "--all"]).0, "passed");
    assert!(project.noted().contains(&"node".to_owned()));
}

/// A project with `composite` can't go without a state file, and none may stay behind.
#[test]
#[ignore = "requires node, Bun 1.5 or newer and FG_WEB_TSC, a node_modules folder with TypeScript"]
fn the_real_tools_check_both_projects_and_leave_no_file() {
    let packages = std::env::var("FG_WEB_TSC").expect("a node_modules folder with TypeScript");
    let node = "{ \"compilerOptions\": { \"composite\": true, \"types\": [] }, \
                \"include\": [\"vite.config.ts\"] }\n";
    for tool in ["tsc", "bun"] {
        let project = project(&format!("tools: {{ typecheck: {tool} }}\n"), node);
        let link = project.root().join("node_modules");
        std::os::unix::fs::symlink(&packages, link).expect("a link");
        both_parts_are_checked(&project);
        let status = std::process::Command::new("git")
            .args(["status", "--short"])
            .current_dir(project.root())
            .output();
        let status = status.expect("Git runs").stdout;
        assert_eq!(String::from_utf8_lossy(&status), "", "{tool}");
    }
}
