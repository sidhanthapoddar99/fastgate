//! Units that start at the top of the checkout, so every file lies below their folder.

use super::{ALL, Project, UNITS};
use std::fs;

/// The three tools and their sources at the top, with a README beside them.
fn at_the_top(unit: &str) -> Project {
    let project = Project::new();
    let root = project.root();
    for folder in ["web", "app"] {
        for entry in fs::read_dir(root.join(folder)).unwrap() {
            let from = entry.unwrap().path();
            let text = fs::read_to_string(&from).unwrap();
            // mypy and ty take every source below their folder, and each one here says it found one.
            let other = [("py", "b.py"), ("ty", "a.py")];
            let name = from.file_name().unwrap().to_str().unwrap();
            if !other.contains(&(unit, name)) {
                project.write(name, &text.replace("../.git/", ".git/"));
            }
        }
        fs::remove_dir_all(root.join(folder)).unwrap();
    }
    let (_, text) = UNITS.iter().find(|(name, _)| *name == unit).unwrap();
    let text = text
        .replace("root = 'web'\n", "")
        .replace("root = 'app'\n", "");
    let text = text
        .replace("['a.py']", "['.']")
        .replace("['b.py']", "['.']");
    let text = text.replace("web/", "").replace("app/", "");
    project.write(
        "fastgate.toml",
        &crate::common::bounded(format!(
            "[target.{unit}]\nrung = 'typecheck'\nlauncher = ['sh']\n{text}"
        )),
    );
    project.write("README.md", "one\n");
    project
}

#[test]
fn an_edit_of_a_file_that_the_tool_never_opens_keeps_the_pass() {
    for unit in ALL {
        let project = at_the_top(unit);
        project.settled(unit, "the first check");
        for file in ["README.md", "src/lib.rs"] {
            let text = fs::read_to_string(project.root().join(file)).unwrap();
            project.write(file, &format!("{text}# two\n"));
            project.reused(unit, file);
        }
    }
}

#[test]
fn an_edit_of_a_source_or_a_config_ends_the_pass() {
    for (unit, files) in [
        ("ts", &["tsconfig.json", "package.json", "a.ts"][..]),
        ("py", &["mypy.ini", "a.py"]),
        ("ty", &["pyproject.toml", "ty.toml", "b.py"]),
    ] {
        let project = at_the_top(unit);
        project.settled(unit, "the first check");
        for file in files {
            let place = project.root().join(file);
            if !place.exists() {
                let empty = [("mypy.ini", "[mypy]\n"), ("package.json", "{}\n")];
                let empty = empty.iter().find(|(name, _)| name == file);
                project.write(file, empty.map_or("\n", |(_, text)| text));
                project.settled(unit, "a new config");
            }
            let text = fs::read_to_string(&place).unwrap();
            project.write(file, &format!("{text}\n"));
            project.settled(unit, file);
        }
    }
}

/// patch-package changes a package in place, and the record of the package manager stays.
#[test]
fn a_patch_counts_for_the_tool_that_reads_the_patched_packages() {
    let project = Project::new();
    project.write("patches/lib+1.0.0.patch", "one\n");
    for unit in ALL {
        project.settled(unit, "the first check");
    }
    project.write("patches/lib+1.0.0.patch", "two\n");
    project.settled("ts", "the patch");
    project.reused("py", "the patch");
}
