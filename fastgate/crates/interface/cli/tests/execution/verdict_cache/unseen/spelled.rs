//! A target is looked up for ignored files on every change set only where its config spells a
//! path into them: a read or a boundary `include` whose path before its first wildcard lies at
//! or below a path Git ignores. A wildcard that could only reach an ignored folder, such as
//! `web/**` over an install, a cache or a build output, looks nothing up: a file that appears
//! there with no change Git sees is no ordinary edit, and the target's key still catches it on
//! its next run.

use super::super::whole::Project;
use crate::common::{commit, document};

/// The `web` lane's boundary lines and its target's reads.
struct Web<'a> {
    boundary: &'a str,
    reads: &'a str,
}

/// A `web` lane with the target `t` and an `other` lane with the target `o`. Git ignores every
/// folder in `ignored`, and each holds its files.
fn lanes(web: Web<'_>, ignored: &[(&str, &[&str])]) -> Project {
    let Web { boundary, reads } = web;
    let project = Project::command(&format!(
        "[boundary.web]\n{boundary}\
         [target.t]\nboundary = 'web'\nrunner = 'command'\ncommand = ['sh', 'note']\n\
         reads = {reads}\n\
         [boundary.other]\npaths = ['other/**']\n\
         [target.o]\nboundary = 'other'\nrunner = 'command'\ncommand = ['sh', 'note']\n"
    ));
    let folders: String = ignored
        .iter()
        .map(|(folder, _)| format!("/{folder}/\n"))
        .collect();
    project.write(".gitignore", &format!("/target\n{folders}"));
    for (folder, files) in ignored {
        for file in *files {
            project.write(&format!("{folder}/{file}"), "one\n");
        }
    }
    for path in ["web/src/main.js", "other/main.js", "README.md"] {
        project.write(path, "one\n");
    }
    commit(project.root(), "two lanes");
    project
}

/// The targets the plan of what changed since `HEAD` runs.
fn planned(project: &Project) -> Vec<String> {
    let out = project
        .sample
        .kept_command()
        .args(["plan", "--json", "--changed", "HEAD"])
        .output();
    let (plan, _) = document(&out.expect("the binary runs"));
    let targets = plan["targets"].as_array().into_iter().flatten();
    let names = targets.filter_map(|target| target["name"].as_str());
    names.map(str::to_owned).collect()
}

/// An install, an environment, a cache and Cargo folders, one of them below a plain folder, all
/// under `web/`, which the wildcards below reach without spelling a path into any of them.
const INSTALLS: &[(&str, &[&str])] = &[
    ("web/node_modules", &["pkg/package.json", "pkg/index.js"]),
    ("web/.venv", &["pyvenv.cfg", "lib/site.py"]),
    ("web/__pycache__", &["main.cpython-313.pyc"]),
    ("web/target", &[".rustc_info.json", "debug/tool"]),
    (
        "web/built",
        &[
            "native/.rustc_info.json",
            "native/debug/tool",
            "source/copy.ts",
        ],
    ),
];

#[test]
fn wildcards_that_only_reach_ignored_folders_look_nothing_up() {
    let web = Web {
        boundary: "paths = ['note', 'web/src/**']\ninclude = ['web/**/*.native.test.*/**']\n",
        reads: "['web/**', 'web/*/{package.json,bun.lock}']",
    };
    let project = lanes(web, INSTALLS);
    project.write("README.md", "two\n");
    assert!(planned(&project).is_empty(), "an edit no target owns");
    project.write("other/main.js", "two\n");
    assert_eq!(planned(&project), ["o"]);
}

#[test]
fn a_read_that_spells_an_ignored_folder_is_looked_up() {
    let web = Web {
        boundary: "paths = ['note', 'web/src/**']\n",
        reads: "['web/dist/**']",
    };
    let project = lanes(web, &[("web/dist", &["app.js"])]);
    project.write("other/main.js", "two\n");
    assert_eq!(planned(&project), ["o", "t"]);
}

#[test]
fn a_boundary_include_that_spells_an_ignored_folder_is_looked_up() {
    let web = Web {
        boundary: "paths = ['note', 'web/src/**']\ninclude = ['web/node_modules/pkg/**']\n",
        reads: "[]",
    };
    let project = lanes(web, INSTALLS);
    project.write("other/main.js", "two\n");
    assert_eq!(planned(&project), ["o", "t"]);
}

/// The key counts what a target writes again as it counts a read.
#[test]
fn a_rewrite_that_spells_an_ignored_folder_is_looked_up() {
    let web = Web {
        boundary: "paths = ['note', 'web/src/**']\n",
        reads: "[]\nrewrites = ['web/dist/**']",
    };
    let project = lanes(web, &[("web/dist", &["app.js"])]);
    project.write("other/main.js", "two\n");
    assert_eq!(planned(&project), ["o", "t"]);
}

/// A line of `.fastignore` keeps an ignored folder that a rule leads from. The boundaries and the
/// reads of the rule's owner do not reach it.
#[test]
fn a_kept_folder_that_a_rule_leads_from_is_looked_up() {
    let web = Web {
        boundary: "paths = ['note', 'web/src/**']\n\
                   [[rule]]\npaths = ['shared/**']\nowner = 't'\n",
        reads: "[]",
    };
    let project = lanes(web, &[("shared/kept", &["a.txt"])]);
    project.write(".fastignore", "!/shared/kept/\n");
    commit(project.root(), "a folder that counts though Git ignores it");
    project.write("other/main.js", "two\n");
    assert_eq!(planned(&project), ["o", "t"]);
}

/// A read that names a folder covers every path below it, as the target's key counts them: an
/// edit to a tracked file there selects the reader, though another lane owns the folder and an
/// unchanged ignored install lies in it.
#[test]
fn a_read_that_names_a_folder_selects_its_reader_for_an_edit_below_it() {
    let web = Web {
        boundary: "paths = ['note', 'web/src/**']\n\
                   [boundary.lib]\npaths = ['shared/**']\n\
                   [target.s]\nboundary = 'lib'\nrunner = 'command'\ncommand = ['sh', 'note']\n",
        reads: "['shared']",
    };
    let project = lanes(web, &[("shared/node_modules", &["pkg/package.json"])]);
    project.write("shared/schema.json", "{}\n");
    commit(project.root(), "a schema the reader's tests read");
    project.write("shared/schema.json", "{\"changed\": true}\n");
    assert_eq!(planned(&project), ["s", "t"]);
    std::fs::remove_file(project.root().join("shared/schema.json")).unwrap();
    assert_eq!(planned(&project), ["s", "t"], "a deletion below the folder");
}

/// A read whose wildcard matches a folder covers every path below that folder too: `shared/*`
/// matches `shared/api`, so an edit or a deletion in it selects the reader.
#[test]
fn a_read_that_matches_a_folder_selects_its_reader_for_an_edit_below_it() {
    let web = Web {
        boundary: "paths = ['note', 'web/src/**']\n\
                   [boundary.lib]\npaths = ['shared/**']\n\
                   [target.s]\nboundary = 'lib'\nrunner = 'command'\ncommand = ['sh', 'note']\n",
        reads: "['shared/*']",
    };
    let project = lanes(web, &[("shared/node_modules", &["pkg/package.json"])]);
    project.write("shared/api/schema.json", "{}\n");
    commit(project.root(), "a schema the reader's tests read");
    project.write("shared/api/schema.json", "{\"changed\": true}\n");
    assert_eq!(planned(&project), ["s", "t"]);
    std::fs::remove_file(project.root().join("shared/api/schema.json")).unwrap();
    assert_eq!(planned(&project), ["s", "t"], "a deletion below the folder");
}

/// The record of a pass holds the ignored file by its name, so that file alone tells of an edit.
/// The tracked one beside it is Git's to tell of.
#[test]
fn a_read_of_an_ignored_and_of_a_tracked_file_looks_nothing_up_by_itself() {
    let project = lanes(
        Web {
            boundary: "paths = ['web/**']\n",
            reads: "['made/table', 'README.md']",
        },
        &[("made", &["table"])],
    );
    assert_eq!(planned(&project), ["t"], "no pass has counted the file");
    let run = project
        .sample
        .kept_command()
        .args(["run", "--json", "t"])
        .output();
    let (report, exit) = document(&run.expect("the binary runs"));
    assert_eq!(exit, 0, "{report}");
    assert!(planned(&project).is_empty(), "nothing changed");
    project.write("made/table", "two\n");
    assert_eq!(planned(&project), ["t"]);
}
