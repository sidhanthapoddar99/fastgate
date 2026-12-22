//! Every path whose change selects a target changes that target's key too, so no change picks a
//! target that then answers with an old pass. One made-up project holds every way a path can
//! select a target. One reason stands for an old pass: a tracked link that changes selects every
//! target, because it could redirect any input, and the key knows which targets reach the link.

use crate::common::{Sample, commit, document, git_command, stdout, write};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

const CONFIG: &str = "
[boundary.base]
paths = ['base/**']
[boundary.lib]
paths = ['lib/**']
uses = ['base']
[boundary.app-files]
paths = ['app/**']
uses = ['lib']
[boundary.api-files]
paths = ['api/**']
[boundary.e2e-files]
paths = ['e2e/**']
[boundary.late-files]
paths = ['late/**']
[boundary.outer-files]
paths = ['outer/**']
[boundary.inner-files]
paths = ['inner/**']
[boundary.style-files]
paths = ['style/**']
[boundary.quiet-files]
paths = ['quiet/**']
[boundary.lone-files]
paths = ['lone/**']

[target.app]
boundary = 'app-files'
runner = 'command'
command = ['sh', 'app/test.sh']
reads = ['data/*.json', 'fixtures', 'named/one.txt']
needs = ['generate']
[target.api]
boundary = 'api-files'
runner = 'command'
command = ['sh', 'api/test.sh']
reaches = ['e2e', 'chained']
[target.e2e]
boundary = 'e2e-files'
runner = 'command'
command = ['sh', 'e2e/test.sh']
reaches = ['late']
[target.late]
boundary = 'late-files'
runner = 'command'
command = ['sh', 'late/test.sh']
[target.outer]
boundary = 'outer-files'
runner = 'command'
command = ['sh', 'outer/test.sh']
[target.inner]
boundary = 'inner-files'
runner = 'command'
command = ['sh', 'inner/test.sh']
covered-by = ['outer']
[target.lone]
boundary = 'lone-files'
runner = 'command'
command = ['sh', 'lone/test.sh']

[target.style]
boundary = 'style-files'
rung = 'lint'
runner = 'command'
command = ['sh', 'style/test.sh']
follows = ['lone', 'app']
[target.quiet]
boundary = 'quiet-files'
runner = 'command'
command = ['sh', 'quiet/test.sh']
reads = ['made/note.txt']

[step.generate]
command = ['sh', 'scripts/generate.sh']
inputs = ['proto', 'scripts/generate.sh']
outputs = ['generated']

[group.chained]
reaches = ['late']
[group.everything]
reaches = ['@default']
[group.pair]
reaches = ['app', 'picks']
[group.picks]
selects = ['api']

[[rule]]
paths = ['*.md']
ignore = true
[[rule]]
paths = ['tool.toml']
owner = 'everything'
[[rule]]
paths = ['one/**', 'lone/kept/**']
except = ['one/free/**']
owner = 'lone'
[[rule]]
paths = ['two/**', 'three']
owner = 'pair'
[[rule]]
paths = ['picked/**']
owner = 'picks'
[[rule]]
paths = ['base-only/**']
owner = 'base'
";

const TARGETS: [&str; 9] = [
    "api", "app", "e2e", "inner", "late", "lone", "outer", "quiet", "style",
];

/// What each link leads its readers to, and the targets whose tests reach it.
const LINKS: [(&str, &str, &[&str]); 6] = [
    ("app/pages", "../kit", &["app", "style"]),
    ("three", "kit", &["api", "app", "style"]),
    ("kit/more", "../far", &["api", "app", "style"]),
    ("far/back", "../kit", &["api", "app", "style"]),
    ("far/file.txt", "../else/file.txt", &["api", "app", "style"]),
    ("late/file.txt", "../else/file.txt", &["late"]),
];

/// The files beside the targets' own and the links.
const FILES: [&str; 20] = [
    "base/a.txt",
    "lib/a.txt",
    "data/a.json",
    "data/a.txt",
    "fixtures/deep/a.txt",
    "named/one.txt",
    "proto/a.proto",
    "one/a.txt",
    "one/free/a.txt",
    "lone/kept/a.txt",
    "two/a.txt",
    "picked/a.txt",
    "base-only/a.txt",
    "kit/a.txt",
    "kit/README.md",
    "far/a.txt",
    "else/file.txt",
    "tool.toml",
    "Cargo.lock",
    ".mise.toml",
];

/// Paths that must select these targets, so that the test cannot pass by selecting nothing: a
/// boundary, one that is used, `reaches`, a rule with a target and one with a group, `reads` of
/// each kind, a step's input, `follows`, and files behind one link and behind two.
const LEADS: [(&str, &[&str]); 16] = [
    ("app/test.sh", &["app", "style"]),
    ("lib/a.txt", &["app", "style"]),
    ("base/a.txt", &["app", "style"]),
    ("api/test.sh", &["api", "e2e", "late"]),
    ("inner/test.sh", &["inner"]),
    ("one/a.txt", &["lone", "style"]),
    ("two/a.txt", &["api", "app", "style"]),
    ("picked/a.txt", &["api"]),
    ("base-only/a.txt", &["app", "style"]),
    ("data/a.json", &["app", "style"]),
    ("fixtures/deep/a.txt", &["app", "style"]),
    ("made/note.txt", &["quiet"]),
    ("proto/a.proto", &["app", "style"]),
    ("kit/a.txt", &["api", "app"]),
    ("far/a.txt", &["api", "app"]),
    ("fastgate.toml", &["api", "app", "e2e", "late", "lone"]),
];

fn project() -> Sample {
    let sample = Sample::new();
    let dir = sample.dir.path();
    crate::common::write_test_project(dir.join("fastgate.toml"), CONFIG).unwrap();
    for name in TARGETS {
        write(dir, &format!("{name}/test.sh"), "exit 0\n");
    }
    write(
        dir,
        "scripts/generate.sh",
        "mkdir -p generated; cp proto/a.proto generated/a\n",
    );
    write(dir, ".gitignore", "/generated/\n/made/\n");
    write(dir, "api/README.md", "# one\n");
    write(dir, "made/note.txt", "# one\n");
    for path in FILES {
        write(dir, path, "# one\n");
    }
    for (link, to, _) in LINKS {
        symlink(to, dir.join(link)).unwrap();
    }
    commit(dir, "every way a path selects a target");
    sample
}

/// The document that fastgate prints for `args`.
fn asked(sample: &Sample, args: &[&str]) -> Value {
    let mut command = sample.kept_command();
    let (doc, exit) = document(&command.args(args).arg("--json").output().unwrap());
    let idle = doc["targets"].as_array().is_some_and(Vec::is_empty);
    assert!(exit == 0 || exit == 3 && idle, "{doc}");
    doc
}

/// The targets of `names` that ran, and did not answer with an old pass.
fn ran(sample: &Sample, names: &[&str]) -> BTreeSet<String> {
    let doc = asked(sample, &[&["run"], names].concat());
    let rows = doc["targets"].as_array().unwrap().iter();
    let ran = rows.filter(|row| row["cache"]["state"] != "reused");
    ran.map(|row| row["name"].as_str().unwrap().to_owned())
        .collect()
}

/// The targets of both rungs that the change of `path` selects.
fn selected(sample: &Sample, path: &str) -> BTreeSet<String> {
    let mut selected = BTreeSet::new();
    for rung in ["test", "lint"] {
        let doc = asked(sample, &["plan", "--changed", "HEAD", "--rung", rung]);
        for target in doc["targets"].as_array().unwrap() {
            // A step names its input as the config does, and the config is one file to a reason.
            let because = |reason: &Value| {
                let of = reason["path"].as_str().unwrap_or("none");
                Path::new(path).starts_with(of) || of.ends_with("/fastgate.toml")
            };
            if target["reasons"].as_array().unwrap().iter().any(because) {
                selected.insert(target["name"].as_str().unwrap().to_owned());
            }
        }
    }
    selected
}

fn names(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

/// What is wrong with every fourth path, from the one at the place `first`.
fn wrong(first: usize) -> Vec<String> {
    let sample = project();
    let dir = sample.dir.path();
    ran(&sample, &TARGETS);
    assert_eq!(ran(&sample, &TARGETS), BTreeSet::new());
    let listed = git_command(dir, &["ls-files"]).output().unwrap();
    let listed = stdout(&listed) + "made/note.txt\n";
    let mut wrong = Vec::new();
    for path in listed.lines().skip(first).step_by(4) {
        let at = dir.join(path);
        let link = LINKS.iter().find(|(link, ..)| *link == path);
        let kept = fs::read(&at).unwrap_or_default();
        if link.is_some() {
            fs::remove_file(&at).unwrap();
            symlink("../else", &at).unwrap();
        } else {
            fs::write(&at, [&kept[..], b"\n# two\n"].concat()).unwrap();
        }
        let selected = selected(&sample, path);
        let picked: Vec<_> = selected.iter().map(String::as_str).collect();
        let ran = match picked.is_empty() {
            true => BTreeSet::new(),
            false => ran(&sample, &picked),
        };
        let must = link.map_or_else(|| selected.clone(), |(.., reach)| names(reach));
        if !must.is_subset(&ran) || !must.is_subset(&selected) {
            wrong.push(format!("{path} selects {selected:?}, and only {ran:?} ran"));
        }
        let leads = LEADS.iter().find(|(lead, _)| *lead == path);
        if let Some((_, leads)) = leads.filter(|(_, leads)| !names(leads).is_subset(&selected)) {
            wrong.push(format!(
                "{path} selects {selected:?} and not all of {leads:?}"
            ));
        }
        fs::remove_file(&at).unwrap();
        match link {
            Some((_, to, _)) => symlink(to, &at).unwrap(),
            None => fs::write(&at, kept).unwrap(),
        }
    }
    wrong
}

#[test]
fn a_change_that_selects_a_target_changes_its_key() {
    let wrong: Vec<_> = std::thread::scope(|threads| {
        let parts: Vec<_> = (0..4)
            .map(|first| threads.spawn(move || wrong(first)))
            .collect();
        parts
            .into_iter()
            .flat_map(|part| part.join().unwrap())
            .collect()
    });
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A full run skips a unit that another target covers, so that target answers for its files.
#[test]
fn a_full_run_tests_an_edit_of_a_unit_that_another_target_covers() {
    let sample = project();
    assert!(ran(&sample, &[]).contains("outer"));
    write(sample.dir.path(), "inner/test.sh", "exit 0 # two\n");
    assert_eq!(ran(&sample, &[]), names(&["outer"]));
}
