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

const SCRIPTS: &str = r"
[boundary.files]
paths = ['src/**']
[target.beside]
boundary = 'files'
runner = 'command'
command = ['sh', 'build/run.sh']
[target.named]
boundary = 'files'
runner = 'command'
command = ['sh', 'build/a[1]\b{c,d}*?.sh']
[target.stepped]
boundary = 'files'
runner = 'command'
command = ['true']
needs = ['prepare']
[target.made]
boundary = 'files'
runner = 'command'
command = ['sh', 'made/test.sh']
needs = ['generate']
[step.prepare]
command = ['sh', 'build/prepare.sh']
inputs = ['src/a.txt']
outputs = ['out']
[step.generate]
command = ['sh', 'build/generate.sh']
inputs = ['src/a.txt']
outputs = ['made']
";

/// A script counts by its content where a command of the target or of a step names it. So a target
/// that writes beside its own script keeps its pass, and one that a step makes counts by what the
/// step reads.
#[test]
fn an_ignored_script_counts_wherever_a_command_names_it() {
    let files = [
        ("src/a.txt", "one\n"),
        (".gitignore", "/build/\n/out/\n/made/\n"),
        ("build/run.sh", "echo $$ > build/$$.log\n"),
        (r"build/a[1]\b{c,d}*?.sh", "exit 0\n"),
        ("build/prepare.sh", "mkdir -p out; echo one > out/a.txt\n"),
        (
            "build/generate.sh",
            "mkdir -p made; echo \"exit 0 # $$\" > made/test.sh\n",
        ),
    ];
    let sample = sample(SCRIPTS, &files, &[]);
    follows(&sample, "beside", "build/run.sh");
    follows(&sample, "named", r"build/a[1]\b{c,d}*?.sh");
    follows(&sample, "stepped", "build/prepare.sh");
    follows(&sample, "made", "build/generate.sh");
    // The step wrote another script each time, and what it reads says that nothing changed.
    runs(&sample, "made");
    let made = sample.dir.path().join("made/test.sh");
    fs::create_dir_all(made.parent().unwrap()).unwrap();
    fs::write(made, "exit 0 # by hand\n").unwrap();
    assert!(!runs(&sample, "made"));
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
