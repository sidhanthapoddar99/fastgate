//! A change selects the targets whose keys it changes. So no change picks a target that then
//! answers with an old pass, and none passes over a target that a full run would start again. One
//! made-up project holds the links, the files that count for every target, and the ways that one
//! file leads to a target through another boundary or a recipe. A changed link selects every target
//! because it could redirect any input. Only the targets that reach it must run.

use crate::common::{Sample, commit, document, git_command, stdout, write};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

const MAIN: &str = ".fastgate/fastgate.yaml";

/// Each file of the config, but [`MAIN`]. The script of a check is `test.sh` in the folder of its
/// boundary.
const CONFIG: [(&str, &str); 9] = [
    ("boundaries/base.yaml", "paths: [base/**]\n"),
    ("boundaries/lib.yaml", "paths: [lib/**]\nuses: [base]\n"),
    (
        "boundaries/app.yaml",
        "paths: [app/**]
uses: [lib]
custom:
  unit:
    type: test
    run: [sh, app/test.sh]
    reads: ['data/*.json', fixtures, named/one.txt]
    recipes: [generate]
",
    ),
    (
        "boundaries/api.yaml",
        "paths: [api/**]
custom: { unit: { type: test, run: [sh, api/test.sh], reads: [] } }
",
    ),
    (
        "boundaries/late.yaml",
        "paths: [late/**]
custom: { unit: { type: test, run: [sh, late/test.sh], reads: [] } }
",
    ),
    (
        "boundaries/lone.yaml",
        "paths: [lone/**]
custom:
  unit: { type: test, run: [sh, lone/test.sh], reads: [] }
  twin: { type: test, run: [sh, lone/test.sh, twin], reads: [] }
  style: { type: lint, run: [sh, lone/test.sh, style], reads: [] }
",
    ),
    (
        "boundaries/quiet.yaml",
        "paths: [quiet/**]
custom: { unit: { type: test, run: [sh, quiet/test.sh], reads: [made/note.txt] } }
",
    ),
    (
        "recipes/generate.yaml",
        "run: [sh, scripts/generate.sh, one]
reads: [proto, scripts/generate.sh]
writes: [generated/**]
",
    ),
    (".fastignore", "/yarn.lock\n"),
];

const TARGETS: [&str; 7] = [
    "api.unit",
    "app.unit",
    "late.unit",
    "lone.style",
    "lone.twin",
    "lone.unit",
    "quiet.unit",
];
/// The checks of one boundary count the same files.
const LONE: [&str; 3] = ["lone.style", "lone.twin", "lone.unit"];

/// What each link leads its readers to, and the targets whose tests reach it.
const LINKS: [(&str, &str, &[&str]); 9] = [
    ("app/pages", "../kit", &["app.unit"]),
    ("three", "kit", &LONE),
    ("kit/more", "../far", &["app.unit"]),
    ("far/back", "../kit", &["app.unit"]),
    ("far/file.txt", "../else/file.txt", &["app.unit"]),
    ("late/file.txt", "../else/file.txt", &["late.unit"]),
    ("late/hop.txt", "../else/hop.txt", &["late.unit"]),
    ("else/hop.txt", "two.txt", &["late.unit"]),
    ("lone/deep.txt", "../three/a.txt", &LONE),
];

/// The files beside the targets' own and the links.
const FILES: [&str; 19] = [
    "base/a.txt",
    "lib/a.txt",
    "data/a.json",
    "data/a.txt",
    "fixtures/deep/a.txt",
    "named/one.txt",
    "proto/a.proto",
    "free/a.txt",
    "kit/a.txt",
    "kit/README.md",
    "far/a.txt",
    "else/file.txt",
    "else/two.txt",
    "Cargo.lock",
    "yarn.lock",
    ".mise.toml",
    ".gitattributes",
    "docs/.gitignore",
    "lone/.gitignore",
];

/// Paths that must select these targets, so that the test cannot pass by selecting nothing: a
/// boundary, one that is used, `reads` of each kind, what a recipe reads, files behind one link and
/// behind two, files that count for every target, one of them in a folder of a boundary, and the
/// files of the config.
const LEADS: [(&str, &[&str]); 27] = [
    ("app/test.sh", &["app.unit"]),
    ("lib/a.txt", &["app.unit"]),
    ("base/a.txt", &["app.unit"]),
    ("api/test.sh", &["api.unit"]),
    ("lone/test.sh", &LONE),
    ("data/a.json", &["app.unit"]),
    ("fixtures/deep/a.txt", &["app.unit"]),
    ("named/one.txt", &["app.unit"]),
    ("made/note.txt", &["quiet.unit"]),
    ("proto/a.proto", &["app.unit"]),
    (
        "kit/a.txt",
        &["app.unit", "lone.style", "lone.twin", "lone.unit"],
    ),
    ("far/a.txt", &["app.unit"]),
    ("else/file.txt", &["app.unit", "late.unit"]),
    ("else/two.txt", &["late.unit"]),
    ("Cargo.lock", &TARGETS),
    (".gitattributes", &TARGETS),
    ("lone/.gitignore", &TARGETS),
    (".fastignore", &TARGETS),
    (MAIN, &TARGETS),
    (".fastgate/boundaries/api.yaml", &["api.unit"]),
    (".fastgate/boundaries/app.yaml", &["app.unit"]),
    (".fastgate/boundaries/base.yaml", &["app.unit"]),
    (".fastgate/boundaries/lib.yaml", &["app.unit"]),
    (".fastgate/boundaries/quiet.yaml", &["quiet.unit"]),
    (".fastgate/boundaries/late.yaml", &["late.unit"]),
    (".fastgate/boundaries/lone.yaml", &LONE),
    (".fastgate/recipes/generate.yaml", &["app.unit"]),
];

fn project() -> Sample {
    let sample = Sample::with_config(&CONFIG);
    let dir = sample.dir.path();
    for boundary in ["api", "app", "late", "lone", "quiet"] {
        write(dir, &format!("{boundary}/test.sh"), "exit 0\n");
    }
    write(
        dir,
        "scripts/generate.sh",
        // A change of the script, its input or its argument changes what `app` reads.
        "mkdir -p generated && cat proto/a.proto scripts/generate.sh > generated/a &&\n\
         echo \"$1\" >> generated/a\n",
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
pub(super) fn asked(sample: &Sample, args: &[&str]) -> Value {
    let mut command = sample.kept_command();
    let (doc, exit) = document(&command.args(args).arg("--json").output().unwrap());
    let idle = doc["targets"].as_array().is_some_and(Vec::is_empty);
    assert!(exit == 0 || exit == 3 && idle, "{doc}");
    doc
}

/// The targets of `names` that ran, and did not answer with an old pass.
fn ran(sample: &Sample, names: &[&str]) -> BTreeSet<String> {
    let doc = asked(sample, &[&["run", "--only", "tests"], names].concat());
    let rows = doc["targets"].as_array().unwrap().iter();
    let ran = rows.filter(|row| row["cache"]["state"] != "reused");
    ran.map(|row| row["name"].as_str().unwrap().to_owned())
        .collect()
}

/// The targets of both rungs that the change of `path` selects.
fn selected(sample: &Sample, path: &str) -> BTreeSet<String> {
    // A recipe names what it reads as the config does.
    let because = |reason: &Value| {
        let of = reason["path"].as_str().unwrap_or("none");
        Path::new(path).starts_with(of)
    };
    picked(sample, &["tests", "lint"], &because)
}

/// The targets of `kinds` that the changes select for a reason that `because` takes.
pub(super) fn picked(
    sample: &Sample,
    kinds: &[&str],
    because: &dyn Fn(&Value) -> bool,
) -> BTreeSet<String> {
    let mut selected = BTreeSet::new();
    for kind in kinds {
        let doc = asked(sample, &["plan", "--delta", "HEAD", "--only", kind]);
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

/// Change an effective setting in each config. A comment alone can keep a pass.
fn edit(path: &str, kept: &[u8]) -> Vec<u8> {
    let (old, new) = match path {
        MAIN => return b"checks: { env: { MORE: two } }\n".to_vec(),
        ".fastgate/recipes/generate.yaml" => (", one]", ", two]"),
        _ if path.starts_with(".fastgate/boundaries/") => ("paths: [", "paths: [free/a.txt, "),
        _ => return [kept, b"\n# two\n"].concat(),
    };
    let config = std::str::from_utf8(kept).unwrap();
    assert!(config.contains(old), "{path}");
    config.replacen(old, new, 1).into_bytes()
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
            fs::write(&at, edit(path, &kept)).unwrap();
        }
        let selected = selected(&sample, path);
        let ran = ran(&sample, &TARGETS);
        let must = match link {
            Some((.., reach)) => names(reach),
            None => selected.clone(),
        };
        if !must.is_subset(&ran) || !ran.is_subset(&selected) {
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
}

#[test]
fn a_recipe_input_selects_and_keys_its_consumer() {
    let sample = Sample::with_config(&[
        (
            "recipes/generate.yaml",
            "run: [sh, scripts/generate.sh]\nreads: ['proto/**', scripts/generate.sh]\nwrites: [generated/a]\n",
        ),
        (
            "boundaries/app.yaml",
            "paths: ['app/**']\ncustom:\n  t:\n    type: test\n    run: [sh, app/test.sh]\n    \
             reads: [app/test.sh]\n    recipes: [generate]\n",
        ),
    ]);
    let dir = sample.dir.path();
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
