//! What in the checkout makes a pass old, and what does not.

use super::{ALL, Project};
use crate::common::kinds::error;
use crate::common::{document, git};
use std::fs;

/// A new name counts for every tool, whatever its kind, and the content of a file for the tools that
/// open its kind alone: a Rust edit must not start tsc, and a Python edit no more. A run also shows
/// that the pass of the run before is there for the units that an edit does not reach.
#[test]
fn a_file_counts_by_its_name_for_all_and_by_its_content_for_the_tools_that_open_it() {
    for project in [Project::new(), Project::with_ty()] {
        each_file_counts(&project);
    }
}

fn each_file_counts(project: &Project) {
    let root = project.root();
    let all = project.units();
    let (typescript, python) = all.split_at(1);
    project.all(&all, "the first check");
    for file in ["web/other.mts", "app/other.py", "app/stubs/a.pyi"] {
        project.write(file, "");
    }
    project.write("data.json", "{}\n");
    project.write("app/py.typed", "");
    project.write("notes.txt", "");
    project.all(&all, "new files");
    for (file, ran) in [
        ("web/other.mts", typescript),
        ("app/other.py", python),
        ("data.json", typescript),
        ("app/stubs/a.pyi", python),
        ("src/lib.rs", &[]),
        ("app/py.typed", python),
        ("notes.md", &[]),
    ] {
        let text = fs::read_to_string(root.join(file)).unwrap();
        project.write(file, &format!("{text}\n"));
        project.all(ran, file);
    }
    let (notes, words) = (root.join("notes.txt"), root.join("words.txt"));
    fs::rename(&notes, &words).unwrap();
    project.all(&all, "a renamed file");
    fs::rename(&words, &notes).unwrap();
    project.all(&[], "the files are as they were");
    fs::remove_file(&notes).unwrap();
    project.all(&all, "a removed file");
    project.all(&[], "nothing changed");
}

#[test]
fn an_ignored_file_counts_by_content_only_when_the_tool_opens_its_kind() {
    let project = Project::new();
    project.write("out/types.d.ts", "export {}\n");
    project.write("out/page.html", "one\n");
    project.settled("ts", "the first check");
    project.write("out/page.html", "two\n");
    project.reused("ts", "an ignored file that TypeScript does not open");
    project.write("out/types.d.ts", "export const a: 1\n");
    project.settled("ts", "an ignored file that TypeScript opens");
    project.write("out/more.html", "");
    project.settled("ts", "a new ignored name");
}

#[test]
fn installed_packages_count_for_the_tool_that_reads_them() {
    let project = Project::new();
    let lock = |version: &str| {
        let lock = format!(r#"{{"packages":{{"node_modules/a":{{"version":"{version}"}}}}}}"#);
        project.write("node_modules/.package-lock.json", &lock);
        let package = format!(r#"{{"name":"a","version":"{version}"}}"#);
        project.write("node_modules/a/package.json", &package);
    };
    lock("1.0.0");
    // TypeScript names each file of a package that it read, in pnpm's store too.
    for file in ["a", ".pnpm/a@1.0.0/node_modules/a"] {
        let file = format!("node_modules/{file}/index.d.ts");
        project.write(&file, "export {}\n");
        let read = project.root().canonicalize().unwrap().join(file);
        project.write(".git/read", &format!("{}\n", read.display()));
        project.settled("ts", "a package that TypeScript read");
        lock("1.1.0");
    }
    fs::remove_file(project.root().join(".git/read")).unwrap();
    lock("1.2.0");
    project.all(&ALL, "the first check");
    lock("2.0.0");
    project.all(&["ts"], "another npm package");
    for project in [project, Project::with_ty()] {
        python_packages_count(&project);
    }
}

fn python_packages_count(project: &Project) {
    let python = ".venv/lib/python3.13/site-packages";
    project.run(&["run", "--only", "types", "--delta", "HEAD"]);
    project.write(".venv/pyvenv.cfg", "version = 3.13.0\n");
    for version in ["1.0", "2.0"] {
        let _ = fs::remove_dir_all(project.root().join(python));
        let record = format!("a-{version}.dist-info/RECORD,,\na.py,sha256={version},1\n");
        project.write(&format!("{python}/a-{version}.dist-info/RECORD"), &record);
        project.write(&format!("{python}/a.py"), "a = 1\n");
        project.all(&[project.python], "another Python package");
    }
    project.all(&[], "nothing changed");
}

#[test]
fn the_tool_its_words_and_its_configs_count() {
    let mypy = Project::new();
    each_program_and_config_counts(&mypy, "app/mypy", "app/mypy.ini");
    // No file says what a flag sets.
    let flag = ["--set", "languages.python.mypy-incremental=true"];
    let out = mypy.run(&["run", "py", flag[0], flag[1], "--json"]);
    let (doc, exit) = document(&out);
    assert_eq!(exit, 0, "{doc}");
    assert!(doc["targets"][0]["reused"].is_null(), "other words: {doc}");
    each_program_and_config_counts(&Project::with_ty(), "app/ty", "app/ty.toml");
}

fn each_program_and_config_counts(project: &Project, program: &str, config: &str) {
    let all = project.units();
    project.all(&all, "the first check");
    let edit = |file: &str, unit: &str| {
        let text = fs::read_to_string(project.root().join(file)).unwrap();
        project.write(file, &format!("{text}\n"));
        project.all(&[unit], file);
    };
    edit("web/tsc", "ts");
    edit(program, project.python);
    // TypeScript takes a config of any kind, which its inventory of sources does not hold.
    project.write("web/tsconfig.json", r#"{"extends":"./base.txt"}"#);
    project.write("web/base.txt", "{}");
    project.write("web/base.json", "{}");
    project.write(config, "");
    project.all(&all, "new config files");
    edit("web/base.txt", "ts");
    edit(config, project.python);
    project.all(&[], "nothing changed");
}

#[test]
fn a_worktree_of_the_same_commit_shares_the_pass() {
    for project in [Project::new(), Project::with_ty()] {
        let root = project.root();
        git(root, &["commit", "-qam", "the change"]);
        let places = tempfile::tempdir().unwrap();
        for (name, answered) in [("one", false), ("two", true)] {
            let place = places.path().join(name);
            project.worktree(&place);
            for unit in project.units() {
                let taken = project.answered_in(&place, unit);
                assert_eq!(taken, answered, "{unit} in {name}");
            }
        }
    }
}

/// Nobody reads the file here, but an import may lead to it, as to any other JSON file.
#[test]
fn a_broken_config_elsewhere_stops_no_unit_and_still_counts() {
    let project = Project::new();
    project.write("web/fixtures/tsconfig.json", "{");
    project.write("web/tsconfig.lib.json", "{");
    project.settled("ts", "broken configs that no call reads");
    project.write(
        "web/fixtures/tsconfig.json",
        "{ \"extends\": \"./missing\" }",
    );
    project.settled("ts", "the content of the broken config");
    project.write("web/tsconfig.json", "{");
    let (doc, exit) = project.check("ts");
    assert_eq!(exit, 3, "{doc}");
    let said = error(&doc);
    assert_eq!(said["code"], "FG9004", "{doc}");
    let cause = said["cause"].as_str().unwrap_or_default();
    assert!(
        cause.contains("`web/tsconfig.json`: invalid TypeScript config"),
        "{cause}"
    );
}

/// ty reads the ignore rules that every worktree shares, from a linked worktree too, so that file
/// counts even while it is absent: one that appears while ty checks leaves no pass.
#[test]
fn an_ignore_file_that_appears_while_ty_checks_a_linked_worktree_leaves_no_pass() {
    let project = Project::with_ty();
    let linked = tempfile::tempdir().unwrap();
    let place = linked.path().join("linked");
    project.worktree(&place);
    // `.git` is a file in the worktree, so its ty logs and acts through paths outside it.
    let outside = tempfile::tempdir().unwrap();
    let (calls, during) = (outside.path().join("calls"), outside.path().join("during"));
    let ty = fs::read_to_string(place.join("app/ty")).unwrap();
    let ty = ty.replace(
        ": ty.calls",
        &format!("echo check >> '{}'", calls.display()),
    );
    let ty = ty.replace("sh ../.git/during", &format!("sh '{}'", during.display()));
    fs::write(place.join("app/ty"), ty).unwrap();
    let exclude = project.root().join(".git/info/exclude");
    fs::remove_file(&exclude).unwrap();
    fs::write(&during, format!("echo 'out/' > '{}'\n", exclude.display())).unwrap();
    let check = || {
        let mut command = project.sample.kept_command();
        command.args(["run", "ty", "--delta", "HEAD~1", "--json"]);
        document(&command.current_dir(&place).output().unwrap())
    };
    let (doc, exit) = check();
    assert_eq!(exit, 3, "{doc}");
    fs::write(&during, "true\n").unwrap();
    fs::remove_file(&exclude).unwrap();
    let ran = || fs::read_to_string(&calls).map_or(0, |calls| calls.lines().count());
    let before = ran();
    let (doc, exit) = check();
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(ran(), before + 1, "the tool runs again: {doc}");
}

#[test]
fn a_native_pass_requires_the_same_committed_fastignore_rules() {
    let project = Project::new();
    let rules = "app/.fastignore";
    let commit_rules = || {
        git(project.root(), &["add", rules]);
        git(project.root(), &["commit", "-qm", "change project rules"]);
    };
    project.write(rules, "/first\n");
    commit_rules();
    project.settled("py", "the initial committed rules");
    project.write(rules, "/second\n");
    project.fresh("py", "the rules changed");
    project.fresh("py", "the rules are still uncommitted");
    commit_rules();
    project.reused("py", "the commit changed no file that the check read");
}
