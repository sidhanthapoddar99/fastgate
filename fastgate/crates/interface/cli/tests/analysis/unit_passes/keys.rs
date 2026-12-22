//! What in the checkout makes a pass old, and what does not.

use super::{ALL, Project};
use crate::common::{document, git};
use std::fs;

/// A project whose units all have a pass, so that a fresh check says that the pass did not count.
fn checked_once() -> Project {
    let project = Project::new();
    for unit in ALL {
        project.settled(unit, "the first check");
    }
    project
}

/// A Rust edit must not start tsc, and a Python edit no more.
#[test]
fn a_file_that_no_tool_opens_does_not_count() {
    let project = checked_once();
    for file in ["src/lib.rs", "notes.md"] {
        project.write(file, "two\n");
        for unit in ALL {
            project.reused(unit, file);
        }
    }
}

#[test]
fn the_content_of_a_file_that_typescript_opens_counts_for_it_alone() {
    let project = checked_once();
    for (file, text) in [("web/other.mts", "export {}\n"), ("data.json", "{}\n")] {
        project.write(file, text);
        for unit in ALL {
            project.settled(unit, "a new name counts for every tool");
        }
        project.write(file, &format!("{text}\n"));
        project.settled("ts", file);
        project.reused("py", file);
        project.reused("ty", file);
    }
}

#[test]
fn the_content_of_a_python_file_counts_for_the_python_tools_alone() {
    let project = checked_once();
    for file in ["app/other.py", "app/stubs/a.pyi", "app/py.typed"] {
        project.write(file, "");
        for unit in ALL {
            project.settled(unit, "a new name counts for every tool");
        }
        project.write(file, "# partial\n");
        project.reused("ts", file);
        project.settled("py", file);
        project.settled("ty", file);
    }
}

#[test]
fn a_new_a_renamed_and_a_removed_file_count_whatever_their_kind() {
    let project = Project::new();
    let root = project.root().to_owned();
    for unit in ALL {
        project.settled(unit, "the first check");
        project.write("notes.txt", "");
        project.settled(unit, "a new file");
        fs::rename(root.join("notes.txt"), root.join("words.txt")).unwrap();
        project.settled(unit, "a renamed file");
        fs::remove_file(root.join("words.txt")).unwrap();
        project.reused(unit, "the files are as they were");
    }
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
    for unit in ALL {
        project.settled(unit, "the first check");
    }
    lock("2.0.0");
    project.settled("ts", "another npm package");
    project.reused("py", "another npm package");
    project.reused("ty", "another npm package");
    let python = ".venv/lib/python3.13/site-packages";
    project.write(".venv/pyvenv.cfg", "version = 3.13.0\n");
    for version in ["1.0", "2.0"] {
        let _ = fs::remove_dir_all(project.root().join(python));
        let record = format!("a-{version}.dist-info/RECORD,,\na.py,sha256={version},1\n");
        project.write(&format!("{python}/a-{version}.dist-info/RECORD"), &record);
        project.write(&format!("{python}/a.py"), "a = 1\n");
        project.settled("py", "another Python package");
        project.settled("ty", "another Python package");
    }
}

#[test]
fn the_tool_its_words_and_its_configs_count() {
    let project = Project::new();
    for unit in ALL {
        project.settled(unit, "the first check");
    }
    for (unit, file) in [("ts", "web/tsc"), ("py", "app/mypy"), ("ty", "app/ty")] {
        let text = fs::read_to_string(project.root().join(file)).unwrap();
        project.write(file, &format!("{text}\n"));
        project.settled(unit, "another program");
    }
    project.reused("ts", "a program of the others");
    for (unit, file) in [("py", "app/mypy.ini"), ("ty", "app/ty.toml")] {
        project.write(file, "");
        project.settled(unit, "a new config file");
        project.write(file, "# two\n");
        project.settled(unit, file);
    }
    // TypeScript takes a config of any kind, which its inventory of sources does not hold.
    project.write("web/tsconfig.json", r#"{"extends":"./base.txt"}"#);
    project.write("web/base.txt", "{}");
    project.write("web/base.json", "{}");
    project.settled("ts", "a config that another one extends");
    project.write("web/base.txt", "{ }");
    project.settled("ts", "web/base.txt");
    // No file says what a flag sets.
    let flag = ["--set", "python.typecheck.mypy.incremental=true"];
    let out = project.run(&["typecheck", "py", flag[0], flag[1], "--json"]);
    let (doc, exit) = crate::common::document(&out);
    assert_eq!(exit, 0, "{doc}");
    assert!(doc["units"][0]["reused"].is_null(), "other words: {doc}");
}

#[test]
fn a_worktree_of_the_same_commit_shares_the_pass() {
    let project = Project::new();
    let root = project.root();
    git(root, &["commit", "-qam", "the change"]);
    let places = tempfile::tempdir().unwrap();
    for (name, answered) in [("one", false), ("two", true)] {
        let place = places.path().join(name);
        project.worktree(&place);
        for unit in ALL {
            assert_eq!(
                project.answered_in(&place, unit),
                answered,
                "{unit} in {name}"
            );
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
    let said = &doc["diagnostics"][0];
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
    let project = Project::new();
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
        command.args(["typecheck", "ty", "--changed", "HEAD~1", "--json"]);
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
