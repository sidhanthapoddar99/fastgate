//! What Git never lists and a pass counts all the same: a script that a command names, and a link
//! that a test follows on. An edit there selects the target, and the target then starts again.

use super::whose::{asked, picked};
use crate::common::{Sample, commit, write};
use std::fs;
use std::os::unix::fs::symlink;

fn sample(config: &str, files: &[(&str, &str)], links: &[(&str, &str)]) -> Sample {
    let sample = Sample::new();
    let dir = sample.dir.path();
    crate::common::write_test_project(dir.join("fastgate.toml"), config).unwrap();
    for (path, text) in files {
        write(dir, path, text);
    }
    for (link, to) in links {
        let link = dir.join(link);
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        symlink(to, link).unwrap();
    }
    commit(dir, "what Git never lists");
    sample
}

/// Whether `target` ran, and did not answer with an old pass.
fn runs(sample: &Sample, target: &str) -> bool {
    let doc = asked(sample, &["run", target]);
    doc["targets"][0]["cache"]["state"] != "reused"
}

/// `target` starts again and is selected after an edit of the file at `path`, and only then.
fn follows(sample: &Sample, target: &str, path: &str) {
    runs(sample, target);
    assert!(!runs(sample, target), "{target} without an edit");
    let own = |sample: &Sample| picked(sample, &["test"], &|_| true).contains(target);
    assert!(!own(sample), "{target} without an edit");
    let at = sample.dir.path().join(path);
    let kept = fs::read(&at).unwrap();
    fs::write(&at, [&kept[..], b"# two\n"].concat()).unwrap();
    assert!(own(sample), "{path} selects {target}");
    assert!(runs(sample, target), "{path} starts {target}");
    fs::write(&at, kept).unwrap();
}

/// A script counts by its content where a command of the target or of a recipe names it. So a
/// target that writes beside its own script keeps its pass, and one that a recipe makes counts by
/// what the recipe reads.
#[test]
fn an_ignored_script_counts_wherever_a_command_names_it() {
    let sample = Sample::new();
    let dir = sample.dir.path();
    let files = [
        (".fastgate/fastgate.yaml", ""),
        (
            ".fastgate/recipes/prepare.yaml",
            "run: [sh, build/prepare.sh]\nreads: [src/a.txt]\nwrites: ['out/**']\n",
        ),
        (
            ".fastgate/recipes/generate.yaml",
            "run: [sh, build/generate.sh]\nreads: [src/a.txt]\nwrites: ['made/**']\n",
        ),
        (
            ".fastgate/boundaries/files.yaml",
            r#"paths: ['src/**']
custom:
  beside:
    type: test
    run: [sh, build/run.sh]
    reads: []
  named:
    type: test
    run: [sh, 'build/a[1]\b{{c,d}}*?.sh']
    reads: []
  stepped:
    type: test
    run: ['true']
    reads: []
    recipes: [prepare]
  made:
    type: test
    run: [sh, made/test.sh]
    reads: []
    recipes: [generate]
"#,
        ),
        ("src/a.txt", "one\n"),
        (".gitignore", "/build/\n/out/\n/made/\n"),
        ("build/run.sh", "echo $$ > build/$$.log\n"),
        (r"build/a[1]\b{c,d}*?.sh", "exit 0\n"),
        ("build/prepare.sh", "mkdir -p out; cat build/prepare.sh > out/a.txt\n"),
        (
            "build/generate.sh",
            "mkdir -p made; printf 'exit 0 # %s\\n' \"$(cat src/a.txt build/generate.sh)\" > made/test.sh\n",
        ),
    ];
    for (path, text) in files {
        write(dir, path, text);
    }
    commit(dir, "what Git never lists");
    follows(&sample, "files.beside", "build/run.sh");
    follows(&sample, "files.named", r"build/a[1]\b{c,d}*?.sh");
    follows(&sample, "files.stepped", "build/prepare.sh");
    follows(&sample, "files.made", "build/generate.sh");
    // The recipe wrote another script each time, and what it reads says that nothing changed.
    runs(&sample, "files.made");
    let made = sample.dir.path().join("made/test.sh");
    fs::create_dir_all(made.parent().unwrap()).unwrap();
    fs::write(made, "exit 0 # by hand\n").unwrap();
    assert!(!runs(&sample, "files.made"));
}

const LINKS: &str = "
[boundary.linked-files]
paths = ['linked/**']
[boundary.ruled-files]
paths = ['other/**']
[target.linked]
boundary = 'linked-files'
runner = 'command'
command = ['true']
[target.ruled]
boundary = 'ruled-files'
runner = 'command'
command = ['true']
[[rule]]
paths = ['ruled/**']
owner = 'ruled'
";

/// A link in an ignored folder leads a test on, where the folder lies behind a link of the boundary
/// or in one that a rule gives to the target. Whatever it leads to counts, to the end.
#[test]
fn a_link_in_an_ignored_folder_leads_on_from_a_linked_and_from_a_ruled_one() {
    let files = [
        ("linked/a.txt", "one\n"),
        ("other/a.txt", "one\n"),
        ("ruled/a.txt", "one\n"),
        ("behind/a.txt", "one\n"),
        ("first/a.txt", "one\n"),
        ("second/a.txt", "one\n"),
        ("third/a.txt", "one\n"),
        ("single.txt", "one\n"),
        (".gitignore", "made/\n"),
    ];
    let links = [
        ("linked/to", "../behind"),
        ("behind/made/on", "../../first"),
        ("behind/made/single.txt", "../../single.txt"),
        ("first/made/on", "../../second"),
        ("ruled/made/deep/on", "../../../third"),
    ];
    let sample = sample(LINKS, &files, &links);
    for path in ["behind/a.txt", "first/a.txt", "second/a.txt", "single.txt"] {
        follows(&sample, "linked", path);
    }
    follows(&sample, "ruled", "third/a.txt");
}
