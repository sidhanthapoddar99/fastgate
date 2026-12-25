//! The code of a block whose commands start a script: what the script imports counts, and data
//! counts by `reads`, or all of it where the block names none.

use super::{NONE, Project, target};
use fastgate_base::test_git::git;

const SCRIPT: &str = "import names\nopen('RAN', 'a').write('gen\\n')\n\
                      open('gen.out', 'w').write(names.FIRST)\n";

fn project(language: &str, command: &str, more: &str, files: &[(&str, &str)]) -> Project {
    let recipe = format!(
        "[recipe.gen]\nlanguage = '{language}'\nrun = [{command}]\nwrites = ['gen.out']\n{more}\n"
    );
    let boundary = format!("paths = ['**']\n{}", target("['gen']"));
    let mut files = files.to_vec();
    files.push((".fastgate/boundaries/all.toml", &boundary));
    let project = Project::new(&recipe, &files);
    git(&project.loaded.root, &["init", "--quiet"]);
    project
}

fn python(more: &str) -> Project {
    let files = [
        ("tools/gen.py", ""),
        ("tools/names.py", "FIRST = 'one'\n"),
        ("tools/other.py", "OTHER = 1\n"),
        ("data.json", "1\n"),
        ("notes.md", "1\n"),
    ];
    let project = project("python", "['python3', 'tools/gen.py']", more, &files);
    let ran = project.dir.path().join("ran");
    let script = SCRIPT.replace("RAN", ran.to_str().unwrap());
    project.write("tools/gen.py", &script);
    project
}

#[test]
fn a_script_counts_with_all_that_it_imports() {
    if crate::test_process::reran() {
        return;
    }
    let project = python("reads = ['data.json']");
    assert_eq!(project.make(), ["gen"]);
    assert_eq!(project.make(), NONE);
    project.write("tools/names.py", "FIRST = 'two'\n");
    assert_eq!(project.due()[0].1, "`tools/names.py` changed");
    assert_eq!(project.make(), ["gen"]);
    project.write("data.json", "2\n");
    assert_eq!(project.make(), ["gen"]);
    for (path, text) in [("tools/other.py", "OTHER = 2\n"), ("notes.md", "2\n")] {
        project.write(path, text);
        assert_eq!(project.make(), NONE, "{path}");
    }
    // What the imports lead to is asked again as soon as one of them moved.
    project.write("tools/names.py", "import other\nFIRST = 'two'\n");
    assert_eq!(project.make(), ["gen"]);
    project.write("tools/other.py", "OTHER = 3\n");
    assert_eq!(project.due()[0].1, "`tools/other.py` changed");
}

#[test]
fn a_script_without_reads_counts_every_file_that_can_be_data() {
    if crate::test_process::reran() {
        return;
    }
    let project = python("");
    assert_eq!(project.make(), ["gen"]);
    assert_eq!(project.make(), NONE);
    project.write("tools/other.py", "OTHER = 2\n");
    assert_eq!(project.make(), NONE);
    project.write("notes.md", "2\n");
    assert_eq!(project.make(), ["gen"]);
}

#[test]
fn a_script_whose_imports_are_computed_counts_all_code_but_for_the_code_that_reads_name() {
    if crate::test_process::reran() {
        return;
    }
    let again = |more: &str| {
        let project = python(more);
        let loader = "import importlib\nFIRST = importlib.import_module('oth' + 'er').__name__\n";
        project.write("tools/names.py", loader);
        assert_eq!(project.make(), ["gen"]);
        assert_eq!(project.make(), NONE);
        project.write("tools/other.py", "OTHER = 2\n");
        project.make()
    };
    assert_eq!(again("reads = ['data.json']"), ["gen"]);
    assert_eq!(again("reads = ['tools/names.py']"), NONE);
}
