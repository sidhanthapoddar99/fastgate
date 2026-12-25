//! Whether a pass can rest on a step that ran while files moved. The rows make one change between
//! the look before the steps and the one after them, and ask what the run asks then.
use super::preparation::looked;
use super::*;
use crate::verdict_cache::built_beside::Builds;
use crate::verdict_cache::preparation::{Revision, Revisions};
use crate::verdict_cache::unsettled::Unrested;
use fastgate_cache::declared::Preparation;
use std::path::PathBuf;

/// The targets `names` behind the step `stage`. Each row writes its config and its files.
fn behind_a_step(names: &[&str], config: &str, files: &[(&str, &str)]) -> Checkout {
    let names = names.iter().map(|name| (*name).to_owned()).collect();
    let mut c = Checkout::new(names, |_| "seed");
    // The looks start no program, so any file stands for the interpreter.
    let bin = c.dir.path().join("bin");
    let program = |name: &str| bin.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    fs::hard_link(program("rustc"), program("sh")).unwrap();
    let root = c.loaded.root.clone();
    let config = format!("[step.stage]\ncommand=['sh','prepare']\n{config}");
    fastgate_workspace::config::migrate::write_test_project(root.join("fastgate.toml"), config)
        .unwrap();
    for (path, text) in [("prepare", "true\n"), ("check", "true\n"), ("seed", "good")] {
        c.write(path, text);
    }
    for (path, text) in files {
        put(&c, path, text);
    }
    committed_checkout(&root);
    c.loaded = load(&LoadOptions::files_only(Find::Upward(root))).unwrap();
    c
}

fn put(c: &Checkout, path: &str, text: &str) {
    fs::create_dir_all(c.loaded.root.join(path).parent().unwrap()).unwrap();
    c.write(path, text);
}

/// Writes what is there already.
fn again(c: &Checkout, path: &str) {
    let text = fs::read_to_string(c.loaded.root.join(path)).unwrap();
    c.write(path, &text);
}

/// Puts another file with the same text in its place.
fn replaced(c: &Checkout, path: &str) {
    let (path, next) = (c.loaded.root.join(path), c.loaded.root.join(".git/next"));
    fs::copy(&path, &next).unwrap();
    fs::rename(next, path).unwrap();
}

fn came_and_went(c: &Checkout, path: &str) {
    let path = c.loaded.root.join(path);
    fs::write(&path, "temporary").unwrap();
    fs::remove_file(path).unwrap();
}

/// The looks at the targets of `c` before and after `change`.
fn around(c: &Checkout, change: impl FnOnce(&Checkout)) -> (Revisions, Revisions) {
    let languages = Languages::new();
    let before = looked(c, &c.claim("before"), &languages);
    change(c);
    let after = looked(c, &c.claim("after"), &languages);
    (before, after)
}

fn revision<'a>(looks: &'a Revisions, name: &str) -> &'a Revision {
    looks[name].as_ref().expect("a look")
}

/// Asserts that a change while the steps run costs `a` its pass over the file or folder `costs`, and
/// whether the reason says to name it in the step's `outputs`. A change that costs nothing has none.
#[track_caller]
fn rests(why: &str, c: &Checkout, change: impl FnOnce(&Checkout), costs: Option<&str>) {
    let (before, after) = around(c, change);
    let dir = c.claim("run");
    let languages = Languages::new();
    let run = c.run(&c.home, &dir, &languages);
    let (found, _) = run.unsettled(&BTreeMap::new(), (&before, &after), &Builds::default());
    let said = found.get("a").map(|unrested| unrested.why.as_str());
    let Some(path) = costs else {
        assert_eq!(said, None, "{why}");
        return;
    };
    let said = said.unwrap_or_else(|| panic!("{why}: a pass would rest on it"));
    assert!(said.contains(&format!("`{path}`")), "{why}: {said}");
    assert!(said.contains("`writes`"), "{why}: {said}");
    // The steps run a second time first, which may leave everything alone.
    assert_ne!(revision(&before, "a"), revision(&after, "a"), "{why}");
}

/// Whether `a` can rest on its steps when `change` happens while they run, or else after them.
fn waits(c: &Checkout, change: impl FnOnce(&Checkout), between: bool) -> Result<(), Unrested> {
    let (before, after) = around(c, change);
    let dir = c.claim("run");
    let languages = Languages::new();
    let run = c.run(&c.home, &dir, &languages);
    let look = |looks| revision(looks, "a").look.as_ref().unwrap();
    run.rests(("a", &[]), (look(&before), look(&after)), between)
}

/// The step `stage` with the config lines `says`. Git ignores what `rules` names.
fn stage(says: &str, rules: &str) -> Checkout {
    staged(says, rules, "**")
}

fn staged(says: &str, rules: &str, paths: &str) -> Checkout {
    let config = format!(
        "{says}\n[boundary.fixture]\npaths=['{paths}']\n[target.a]\nboundary='fixture'\n\
         needs=['stage']\nrunner='command'\ncommand=['sh','check']\n"
    );
    let files = [("gen", "good"), ("sub/keep", "kept"), (".gitignore", rules)];
    behind_a_step(&["a"], &config, &files)
}

const IGNORED: &str = "/gen\n/sub/\n";

type Change = fn(&Checkout);

/// The ways to write something again, each with what it moves.
const AGAIN: [(&str, &str, Change); 3] = [
    ("written again", "gen", |c| again(c, "gen")),
    ("replaced by the same", "gen", |c| replaced(c, "gen")),
    ("came and went", "sub", |c| came_and_went(c, "sub/t")),
];

/// Nobody can tell an edit and its undo from a step that writes what was there, so no pass rests on
/// such a file. The checkouts are made one after
/// another, because each holds a link to the test program.
#[test]
fn an_input_that_is_written_again_costs_the_pass() {
    for (says, rules) in [
        ("", ""),
        ("inputs=['seed']", ""),
        ("inputs=['gen','sub/keep']", IGNORED),
    ] {
        for (why, path, change) in AGAIN {
            let why = format!("{why}, {says} {rules:?}");
            rests(&why, &stage(says, rules), change, Some(path));
        }
    }
}

/// Targets behind a step that names its `outputs` run one after another, so each asks for itself
/// whether it can rest on the step.
#[test]
fn naming_what_a_step_writes_again_keeps_the_pass() {
    for (says, paths) in [
        ("outputs=['gen','sub']", "**"),
        ("inputs=['seed','gen']\noutputs=['gen','sub']", "check"),
    ] {
        for (why, _, change) in AGAIN {
            let kept = waits(&staged(says, "", paths), change, true);
            assert!(kept.is_ok(), "{why}, {says}: {kept:?}");
        }
    }
    let costs = waits(&stage("outputs=['sub']", ""), AGAIN[0].2, true).unwrap_err();
    assert!(costs.why.contains("`gen`"), "{costs:?}");
    assert!(costs.why.contains("`writes`"), "{costs:?}");
}

/// What such a file holds right after the step counts for the targets. But the step may have read a
/// file that came and went while it ran, and nobody can say what it held.
#[test]
fn an_ignored_file_that_no_step_names_costs_the_pass_only_when_it_came_and_went() {
    for says in ["", "inputs=['seed']"] {
        for (why, path, change) in AGAIN {
            let costs = (path == "sub").then_some(path);
            rests(why, &stage(says, IGNORED), change, costs);
        }
    }
}

/// The step names an ignored file and an ignored folder as what it reads, and the target names its
/// own reads.
#[test]
fn a_named_ignored_input_counts_whatever_the_target_reads() {
    let changes: [(&str, &str, Change); 3] = [
        ("replaced by the same", "seed", |c| replaced(c, "seed")),
        ("changed and put back", "seed", |c| {
            c.write("seed", "bad");
            c.write("seed", "good");
        }),
        ("came and went", "cache/nested", |c| {
            came_and_went(c, "cache/nested/new");
        }),
    ];
    for (why, path, change) in changes {
        let config = "inputs=['seed','prepare','cache']\n[boundary.fixture]\n\
             paths=['seed','prepare','check']\n[target.a]\nboundary='fixture'\nneeds=['stage']\n\
             runner='command'\ncommand=['sh','check']\ncache-inputs='declared'\nreads=['check']\n";
        let files = [
            ("cache/nested/keep", "present"),
            (".gitignore", "/seed\n/cache/\n"),
        ];
        rests(
            why,
            &behind_a_step(&["a"], config, &files),
            change,
            Some(path),
        );
    }
}

/// The rules of a project that keeps folders for scratch in Git, each with one tracked file.
const SCRATCH: &str = "logs\n!/logs/\n/logs/*\n!/logs/.gitignore\n/data/\n/.worktrees/\n";

/// A target that reads `reads`, behind a step whose computed command may read the whole checkout,
/// with the lines `include` in its boundary.
fn scratch(rules: &str, reads: &str, include: &str) -> Checkout {
    let config = format!(
        "[boundary.fixture]\npaths=['**']\n{include}\n[target.a]\nboundary='fixture'\n\
         needs=['stage']\nrunner='command'\ncommand=['sh','check']\nreads=[{reads}]\n"
    );
    let ignored = "*\n!.gitignore\n!.gitkeep\n";
    let files = [
        ("prepare", "tool=true\n\"$tool\"\n"),
        ("logs/.gitignore", ignored),
        ("data/.gitignore", ignored),
        ("data/.gitkeep", ""),
        (".worktrees/.gitignore", ignored),
        ("data/live/sub/input", "bad"),
        ("data/next/sub/input", "good"),
        (".fastignore", rules),
    ];
    behind_a_step(&["a"], &config, &files)
}

/// Shows the step other files under the path of a folder, and puts the folder back.
fn swap_the_folder(c: &Checkout) {
    let data = c.loaded.root.join("data");
    for (from, to) in [
        ("live", "saved"),
        ("next", "live"),
        ("live", "next"),
        ("saved", "live"),
    ] {
        fs::rename(data.join(from), data.join(to)).unwrap();
    }
}

#[test]
fn a_file_that_came_and_went_in_a_scratch_folder_costs_the_pass_when_something_counts_it() {
    let (read, include) = ("'data/live/sub/input'", "include=['data/live/sub/input']");
    let kept = format!("{SCRATCH}!/logs/input\n");
    let rows: [(&str, Checkout, Change); 5] = [
        ("only Git ignores it", scratch("", "", ""), |c| {
            came_and_went(c, "data/input");
        }),
        (
            "a read names it",
            scratch(SCRATCH, "'data/*.in'", ""),
            |c| {
                came_and_went(c, "data/x.in");
            },
        ),
        ("a rule keeps it", scratch(&kept, "", ""), |c| {
            came_and_went(c, "logs/input");
        }),
        ("under a read", scratch(SCRATCH, read, ""), swap_the_folder),
        (
            "under an include",
            scratch(SCRATCH, "", include),
            swap_the_folder,
        ),
    ];
    for (why, c, change) in rows {
        let (before, after) = around(&c, change);
        let dir = c.claim("run");
        let languages = Languages::new();
        let run = c.run(&c.home, &dir, &languages);
        let (found, _) = run.unsettled(&BTreeMap::new(), (&before, &after), &Builds::default());
        let said = found.get("a").map(|unrested| unrested.why.as_str());
        let said = said.unwrap_or_else(|| panic!("{why}: a pass would rest on it"));
        assert!(said.contains("no pass can say"), "{why}: {said}");
        assert_ne!(revision(&before, "a"), revision(&after, "a"), "{why}");
    }
}

/// The steps do not even run again.
#[test]
fn what_nothing_counts_in_a_scratch_folder_moves_nothing() {
    let c = scratch(SCRATCH, "", "");
    let changes: [(&str, Change); 2] = [
        ("a new file beside the tracked one", |c| {
            c.write("data/new", "generated");
        }),
        ("a new worktree", |c| {
            let add = [
                "worktree",
                "add",
                "-q",
                "--detach",
                ".worktrees/other",
                "HEAD",
            ];
            git(&c.loaded.root, &add);
        }),
    ];
    for (why, change) in changes {
        let languages = Languages::new();
        let look = |when: &str| looked(&c, &c.claim(&format!("{when} {why}")), &languages);
        let before = look("before");
        change(&c);
        assert_eq!(
            revision(&before, "a"),
            revision(&look("after"), "a"),
            "{why}"
        );
    }
}

/// A folder's stamp cannot tell a log that Git ignores from a counted file that came and went, so
/// the steps run once more.
#[test]
fn a_new_log_beside_a_tracked_file_runs_the_steps_again() {
    let c = scratch("", "", "");
    let (before, after) = around(&c, |c| c.write("logs/meanwhile.log", "another program's"));
    let (was, now) = (revision(&before, "a"), revision(&after, "a"));
    assert_ne!(was, now);
    let (paths, _) = Preparation::changes([(was.paths.as_ref(), now.paths.as_ref())]);
    assert!(paths.contains(&PathBuf::from("logs")), "{paths:?}");
}

/// After the steps only what an input holds counts, whether Git lists it or a step names it.
#[test]
fn an_edit_after_the_steps_costs_the_pass_of_a_target_that_waited() {
    for rules in ["", "/seed\n"] {
        let stage = || stage("inputs=['seed']\noutputs=['gen']", rules);
        let kept = waits(&stage(), |c| again(c, "seed"), false);
        assert!(kept.is_ok(), "{rules:?}: {kept:?}");
        let costs = waits(&stage(), |c| c.write("seed", "bad"), false).unwrap_err();
        assert_eq!(costs.changed.as_deref(), Some("`seed`"), "{rules:?}");
    }
}

/// The settings of a program lie in the home, so no input holds them. The step ran with the old ones,
/// and a pass would say that it ran with the new ones.
#[test]
fn settings_that_change_around_a_step_cost_the_pass() {
    let home = tempfile::tempdir().unwrap();
    let env = format!(
        "inputs=['prepare']\nenv={{HOME='{}'}}",
        home.path().display()
    );
    let settings = home.path().join(".gitconfig");
    for (between, when) in [(true, "while the recipes"), (false, "after the recipes")] {
        let c = stage(&env, "");
        c.write("prepare", "git --version\n");
        fs::write(&settings, "").unwrap();
        let edit = |_: &Checkout| fs::write(&settings, "[user]").unwrap();
        let costs = waits(&c, edit, between).unwrap_err();
        let said = format!("a tool or a package changed {when}");
        assert!(costs.why.starts_with(&said), "{costs:?}");
        assert_eq!(costs.changed, None, "{costs:?}");
    }
}

/// What two targets lost alone and what they lost together is counted once each.
#[test]
fn the_removals_of_two_targets_are_counted_once() {
    let mut config =
        String::from("inputs=['prepare']\n[boundary.fixture]\npaths=['prepare','check']\n");
    for name in ["a", "b"] {
        config.push_str(&format!(
            "[target.{name}]\nboundary='fixture'\nneeds=['stage']\nrunner='command'\n\
             command=['sh','check']\nreads=['{name}/*.json','both/*.json']\n"
        ));
    }
    let removed = ["a/private.json", "b/private.json", "both/shared.json"];
    let mut files = removed.map(|path| (path, "data")).to_vec();
    files.push((".gitignore", "/both/\n/a/\n/b/\n"));
    let c = behind_a_step(&["a", "b"], &config, &files);
    let (before, after) = around(&c, |c| {
        for path in removed {
            fs::remove_file(c.loaded.root.join(path)).unwrap();
        }
    });
    let of = |name| {
        let (was, now) = (revision(&before, name), revision(&after, name));
        (was.paths.as_ref(), now.paths.as_ref())
    };
    let (paths, removed) = Preparation::changes([of("a"), of("b")]);
    assert_eq!((paths, removed), (Vec::new(), 3));
}
