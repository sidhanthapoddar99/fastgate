//! A target is looked up for ignored files on every change set only where its config spells a
//! path into them: a read of a check or of its boundary whose path before its first wildcard lies
//! at or below a path Git ignores. A wildcard that could only reach an ignored folder, such as
//! `web/**` over an install, a cache or a build output, looks nothing up: a file that appears
//! there with no change Git sees is no ordinary edit, and the target's key still catches it on
//! its next run.

use super::super::whole::{CHECK, Project};
use super::command_of;
use crate::common::{commit, document};

/// The check of the lane beside the first.
const OTHER: &str = "other.unit";

/// A lane of the files `paths` with a line for its check, and the lane `other`. Git ignores every
/// folder in `ignored`, and each holds its files.
fn lanes(paths: &str, line: &str, ignored: &[(&str, &[&str])]) -> Project {
    lanes_with(&command_of(paths).replace("reads: []", line), &[], ignored)
}

/// The same with the whole boundary `app`, and with `more` as further files of the config.
fn lanes_with(app: &str, more: &[(&str, &str)], ignored: &[(&str, &[&str])]) -> Project {
    let other = command_of("other/**");
    let own = [
        ("boundaries/app.yaml", app),
        ("boundaries/other.yaml", other.as_str()),
    ];
    let project = Project::custom_with(&[&own[..], more].concat());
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

/// The lane of a web app.
const WEB: &str = "note, web/src/**";

/// The check of a library beside the app.
const LIBRARY: &str = "lib.unit";

/// The app's check reads `reads` in the library's folder, which holds an ignored install too.
fn beside_a_library(reads: &str) -> Project {
    let app = command_of(WEB).replace("reads: []", &format!("reads: {reads}"));
    let library = command_of("shared/**");
    let more = [("boundaries/lib.yaml", library.as_str())];
    let install: &[(&str, &[&str])] = &[("shared/node_modules", &["pkg/package.json"])];
    lanes_with(&app, &more, install)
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
    let reads = "reads: ['web/**', 'web/*/{package.json,bun.lock}']";
    let own = command_of(WEB).replace("reads: []", reads);
    let app = format!("reads: ['web/**/*.native.test.*/**']\n{own}");
    let project = lanes_with(&app, &[], INSTALLS);
    project.write("README.md", "two\n");
    assert!(planned(&project).is_empty(), "an edit no target owns");
    project.write("other/main.js", "two\n");
    assert_eq!(planned(&project), [OTHER]);
}

#[test]
fn a_read_that_spells_an_ignored_folder_is_looked_up() {
    let project = lanes(WEB, "reads: ['web/dist/**']", &[("web/dist", &["app.js"])]);
    project.write("other/main.js", "two\n");
    assert_eq!(planned(&project), [CHECK, OTHER]);
}

#[test]
fn a_boundary_read_that_spells_an_ignored_folder_is_looked_up() {
    let app = format!("reads: ['web/node_modules/pkg/**']\n{}", command_of(WEB));
    let project = lanes_with(&app, &[], INSTALLS);
    project.write("other/main.js", "two\n");
    assert_eq!(planned(&project), [CHECK, OTHER]);
}

/// The key counts what a target writes again as it counts a read.
#[test]
fn a_rewrite_that_spells_an_ignored_folder_is_looked_up() {
    let writes = "reads: []\n    writes: ['web/dist/**']";
    let project = lanes(WEB, writes, &[("web/dist", &["app.js"])]);
    project.write("other/main.js", "two\n");
    assert_eq!(planned(&project), [CHECK, OTHER]);
}

/// A read that names a folder covers every path below it, as the target's key counts them: an
/// edit to a tracked file there selects the reader, though another lane owns the folder and an
/// unchanged ignored install lies in it.
#[test]
fn a_read_that_names_a_folder_selects_its_reader_for_an_edit_below_it() {
    let project = beside_a_library("['shared']");
    project.write("shared/schema.json", "{}\n");
    commit(project.root(), "a schema the reader's tests read");
    project.write("shared/schema.json", "{\"changed\": true}\n");
    assert_eq!(planned(&project), [CHECK, LIBRARY]);
    std::fs::remove_file(project.root().join("shared/schema.json")).unwrap();
    assert_eq!(
        planned(&project),
        [CHECK, LIBRARY],
        "a deletion below the folder"
    );
}

/// A read whose wildcard matches a folder covers every path below that folder too: `shared/*`
/// matches `shared/api`, so an edit or a deletion in it selects the reader.
#[test]
fn a_read_that_matches_a_folder_selects_its_reader_for_an_edit_below_it() {
    let project = beside_a_library("['shared/*']");
    project.write("shared/api/schema.json", "{}\n");
    commit(project.root(), "a schema the reader's tests read");
    project.write("shared/api/schema.json", "{\"changed\": true}\n");
    assert_eq!(planned(&project), [CHECK, LIBRARY]);
    std::fs::remove_file(project.root().join("shared/api/schema.json")).unwrap();
    assert_eq!(
        planned(&project),
        [CHECK, LIBRARY],
        "a deletion below the folder"
    );
}

/// The record of a pass holds the ignored file by its name, so that file alone tells of an edit.
/// The tracked one beside it is Git's to tell of.
#[test]
fn a_read_of_an_ignored_and_of_a_tracked_file_looks_nothing_up_by_itself() {
    let reads = "reads: [made/table, README.md]";
    let project = lanes("web/**", reads, &[("made", &["table"])]);
    assert_eq!(planned(&project), [CHECK], "no pass has counted the file");
    let run = project
        .sample
        .kept_command()
        .args(["run", "--json", CHECK])
        .output();
    let (report, exit) = document(&run.expect("the binary runs"));
    assert_eq!(exit, 0, "{report}");
    assert!(planned(&project).is_empty(), "nothing changed");
    project.write("made/table", "two\n");
    assert_eq!(planned(&project), [CHECK]);
}
