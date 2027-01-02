//! What Git never lists and a pass counts all the same: a script that a command names, and a link
//! that a test follows on. An edit there selects the target, and the target then starts again.

use super::whose::{asked, picked};
use crate::common::{Sample, commit, write};
use std::fs;
use std::os::unix::fs::symlink;

fn sample(boundary: (&str, &str), files: &[(&str, &str)], links: &[(&str, &str)]) -> Sample {
    let sample = Sample::with_config(&[boundary]);
    let dir = sample.dir.path();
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
    let own = |sample: &Sample| picked(sample, &["tests"], &|_| true).contains(target);
    assert!(!own(sample), "{target} without an edit");
    let at = sample.dir.path().join(path);
    let kept = fs::read(&at).unwrap();
    fs::write(&at, [&kept[..], b"# two\n"].concat()).unwrap();
    assert!(own(sample), "{path} selects {target}");
    assert!(runs(sample, target), "{path} starts {target}");
    fs::write(&at, kept).unwrap();
}

const SCRIPTS: (&str, &str) = (
    "boundaries/files.yaml",
    r"
paths: ['src/**']
custom:
  beside: { type: test, run: [sh, build/run.sh], reads: [] }
  named: { type: test, run: [sh, 'build/a[1]\b{{c,d}}*?.sh'], reads: [] }
",
);

/// A script counts by its content where a command of the target names it. So a target that writes
/// beside its own script keeps its pass.
#[test]
fn an_ignored_script_counts_where_a_command_names_it() {
    let files = [
        ("src/a.txt", "one\n"),
        (".gitignore", "/build/\n"),
        ("build/run.sh", "echo $$ > build/$$.log\n"),
        (r"build/a[1]\b{c,d}*?.sh", "exit 0\n"),
    ];
    let sample = sample(SCRIPTS, &files, &[]);
    follows(&sample, "files.beside", "build/run.sh");
    follows(&sample, "files.named", r"build/a[1]\b{c,d}*?.sh");
}

const LINKS: (&str, &str) = (
    "boundaries/files.yaml",
    "paths: ['linked/**']\ncustom:\n  linked: { type: test, run: ['true'], reads: [] }\n",
);

/// A link in an ignored folder leads a test on, where the folder lies behind a link of the
/// boundary. Whatever it leads to counts, to the end.
#[test]
fn a_link_in_an_ignored_folder_leads_on_from_a_linked_one() {
    let files = [
        ("linked/a.txt", "one\n"),
        ("behind/a.txt", "one\n"),
        ("first/a.txt", "one\n"),
        ("second/a.txt", "one\n"),
        ("single.txt", "one\n"),
        (".gitignore", "made/\n"),
    ];
    let links = [
        ("linked/to", "../behind"),
        ("behind/made/on", "../../first"),
        ("behind/made/single.txt", "../../single.txt"),
        ("first/made/on", "../../second"),
    ];
    let sample = sample(LINKS, &files, &links);
    for path in ["behind/a.txt", "first/a.txt", "second/a.txt", "single.txt"] {
        follows(&sample, "files.linked", path);
    }
}
