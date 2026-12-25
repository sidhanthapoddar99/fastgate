//! A change selects the targets whose keys it changes. So no change picks a target that then
//! answers with an old pass, and none passes over a target that a full run would start again. One
//! made-up project holds the links and the files that count for every target, and
//! [`routes`](super::routes) every way that one target leads to another. These reasons stand for a
//! difference:
//!
//! - A tracked link that changes selects every target, because it could redirect any input, and the
//!   key knows which targets reach the link.
//! - A target that covers a unit counts the unit's files, because a full run asks it for them. A
//!   change of one selects the unit itself.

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
[target.twin]
boundary = 'lone-files'
runner = 'command'
command = ['sh', 'lone/test.sh', 'twin']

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

const TARGETS: [&str; 10] = [
    "api", "app", "e2e", "inner", "late", "lone", "outer", "quiet", "style", "twin",
];

/// What each link leads its readers to, and the targets whose tests reach it.
const LINKS: [(&str, &str, &[&str]); 9] = [
    ("app/pages", "../kit", &["app", "style"]),
    ("three", "kit", &["api", "app", "lone", "style"]),
    ("kit/more", "../far", &["api", "app", "style"]),
    ("far/back", "../kit", &["api", "app", "style"]),
    ("far/file.txt", "../else/file.txt", &["api", "app", "style"]),
    ("late/file.txt", "../else/file.txt", &["late"]),
    ("late/hop.txt", "../else/hop.txt", &["late"]),
    ("else/hop.txt", "two.txt", &["late"]),
    (
        "lone/deep.txt",
        "../three/a.txt",
        &["lone", "style", "twin"],
    ),
];

/// The files beside the targets' own and the links.
const FILES: [&str; 26] = [
    "base/a.txt",
    "lib/a.txt",
    "data/a.json",
    "data/a.txt",
    "fixtures/deep/a.txt",
    "named/one.txt",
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
    "else/two.txt",
    "else/free.txt",
    "tool.toml",
    "Cargo.lock",
    "yarn.lock",
    ".mise.toml",
    ".gitattributes",
    "docs/.gitignore",
    "lone/.gitignore",
    ".fastgate/reads.toml",
];

/// Paths that must select these targets, so that the test cannot pass by selecting nothing: a
/// boundary, one that is used, `reaches`, a rule with a target and one with a group, `reads` of
/// each kind, a step's input, `follows`, files behind one link and behind two, and files that count
/// for every target, one of them in a folder of a boundary.
const LEADS: [(&str, &[&str]); 21] = [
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
    ("kit/a.txt", &["api", "app", "lone"]),
    ("far/a.txt", &["api", "app"]),
    ("else/file.txt", &["api", "app", "late"]),
    ("else/two.txt", &["late"]),
    ("Cargo.lock", &TARGETS),
    (".gitattributes", &TARGETS),
    ("lone/.gitignore", &TARGETS),
    (".fastgate/reads.toml", &TARGETS),
    ("fastgate.toml", &["api", "app", "e2e", "late", "lone"]),
];

/// The file that the key of a target holds though a change of it does not select the target, because
/// the config says so: a check unit runs for the names in its `follows`.
const SAID: (&str, &[&str]) = ("style/test.sh", &["style"]);

fn project() -> Sample {
    let sample = Sample::new();
    let dir = sample.dir.path();
    crate::common::write_test_project(dir.join("fastgate.toml"), CONFIG).unwrap();
    for name in TARGETS.iter().filter(|name| **name != "twin") {
        write(dir, &format!("{name}/test.sh"), "exit 0\n");
    }
    write(dir, ".gitignore", "/made/\n");
    write(dir, ".fastignore", "/yarn.lock\n");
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

/// Where the config of each boundary lies. Each file there counts for every target, as every file of
/// the config does and whatever it holds, so a run with one of them changed tells of them all.
const BOUNDARIES: &str = ".fastgate/boundaries/";

/// The document that fastgate prints for `args`.
pub(super) fn asked(sample: &Sample, args: &[&str]) -> Value {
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

/// The targets of both rungs that the change of `path` selects, with those that another selected
/// target covers.
fn selected(sample: &Sample, path: &str) -> BTreeSet<String> {
    // A step names its input as the config does, and the config is one file to a reason.
    let because = |reason: &Value| {
        let of = reason["path"].as_str().unwrap_or("none");
        Path::new(path).starts_with(of) || of.ends_with("/fastgate.toml")
    };
    picked(sample, &["test", "lint"], &because)
}

/// The targets of `rungs` that the changes select for a reason that `because` takes.
pub(super) fn picked(
    sample: &Sample,
    rungs: &[&str],
    because: &dyn Fn(&Value) -> bool,
) -> BTreeSet<String> {
    let mut selected = BTreeSet::new();
    for rung in rungs {
        let doc = asked(sample, &["plan", "--changed", "HEAD", "--rung", rung]);
        let rows = |of: &str| doc[of].as_array().cloned().unwrap_or_default();
        for target in rows("targets").into_iter().chain(rows("covered")) {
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
    let mut boundaries = listed.lines().filter(|path| path.starts_with(BOUNDARIES));
    let run_for = boundaries.next().expect("the file of a boundary");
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
        let alike = path.starts_with(BOUNDARIES) && path != run_for;
        let ran = if alike {
            names(&TARGETS)
        } else {
            ran(&sample, &TARGETS)
        };
        let must = link.map_or_else(|| selected.clone(), |(.., reach)| names(reach));
        let mut may = selected.clone();
        if selected.contains("inner") {
            may.insert("outer".into());
        }
        if let Some((_, said)) = Some(SAID).filter(|(said, _)| *said == path) {
            may.extend(names(said));
        }
        if !must.is_subset(&ran) || !ran.is_subset(&may) {
            wrong.push(format!("{path} selects {selected:?}, and {ran:?} ran"));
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
fn a_change_selects_the_targets_whose_keys_it_changes() {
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

/// A pass is for one target, so it holds whichever other targets a run asks for beside it.
#[test]
fn a_pass_holds_whatever_is_asked_beside_it() {
    let sample = project();
    ran(&sample, &TARGETS);
    for name in TARGETS {
        assert_eq!(ran(&sample, &[name]), BTreeSet::new());
        let others: Vec<_> = TARGETS.into_iter().filter(|other| *other != name).collect();
        assert_eq!(ran(&sample, &others), BTreeSet::new(), "without {name}");
    }
    // A full run skips a unit that another target covers, so that target answers for its files.
    write(sample.dir.path(), "inner/test.sh", "exit 0 # two\n");
    assert_eq!(ran(&sample, &[]), names(&["outer"]));
}

#[test]
fn a_recipe_input_selects_and_keys_its_consumer() {
    let sample = Sample::new();
    let dir = sample.dir.path();
    write(dir, ".fastgate/fastgate.yaml", "");
    write(
        dir,
        ".fastgate/recipes/generate.yaml",
        "run: [sh, scripts/generate.sh]\nreads: ['proto/**', scripts/generate.sh]\nwrites: [generated/a]\n",
    );
    write(
        dir,
        ".fastgate/boundaries/app.yaml",
        "paths: ['app/**']\ncustom:\n  t:\n    type: test\n    run: [sh, app/test.sh]\n    \
         reads: [app/test.sh]\n    recipes: [generate]\n",
    );
    write(dir, "app/test.sh", "exit 0\n");
    write(dir, "proto/a.proto", "one\n");
    write(
        dir,
        "scripts/generate.sh",
        "mkdir -p generated; cat proto/a.proto scripts/generate.sh > generated/a\n",
    );
    write(dir, ".gitignore", "/generated/\n");
    commit(dir, "recipe selects and keys consumer");
    assert_eq!(ran(&sample, &["app.t"]), names(&["app.t"]));
    assert_eq!(ran(&sample, &["app.t"]), BTreeSet::new());
    for path in ["proto/a.proto", "scripts/generate.sh"] {
        let at = dir.join(path);
        let kept = fs::read(&at).unwrap();
        fs::write(&at, [&kept[..], b"\n# two\n"].concat()).unwrap();
        let got = picked(&sample, &["test"], &|_| true);
        assert_eq!(got, names(&["app.t"]), "{path}");
        assert_eq!(ran(&sample, &["app.t"]), names(&["app.t"]), "{path}");
        fs::write(&at, kept).unwrap();
    }
}
