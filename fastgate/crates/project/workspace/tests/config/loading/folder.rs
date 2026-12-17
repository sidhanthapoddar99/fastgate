//! The project's `.fastgate/` folder: which files load, as which layer, and what a target in it
//! starts as.

use crate::config::common::*;
use fastgate_workspace::config::de::Sourced;
use fastgate_workspace::config::{Find, LayerKind, LoadOptions, Loaded, load};
use fastgate_workspace::select::SelectionKind;
use std::path::Path;

/// A boundary's own file with one target.
const SUITE_FILE: &str =
    "paths = ['suite/**']\n[target.suite]\nrunner = \"command\"\ncommand = [\"suite\"]\n";
const SUITE_PATH: &str = ".fastgate/boundaries/api.toml";

fn selection(loaded: &Loaded, target: &str) -> SelectionKind {
    loaded.config.model.targets[target].selection
}

#[test]
fn a_boundary_file_joins_without_an_include_and_a_persons_own_target_runs_only_by_name() {
    let s = Setup::new(
        &[
            ("fastgate.toml", TARGET),
            (SUITE_PATH, SUITE_FILE),
            (
                ".fastgate/local/me.toml",
                "[target.mine]\nboundary='lane'\nrunner = \"command\"\ncommand = [\"m\"]\n",
            ),
        ],
        &[],
    );
    let l = s.load(&[], &[]).expect("loads");
    assert!(l.warnings.is_empty(), "{:#?}", l.warnings);
    assert_eq!(selection(&l, "suite"), SelectionKind::Default);
    assert_eq!(selection(&l, "t"), SelectionKind::Default);
    assert_eq!(selection(&l, "mine"), SelectionKind::OptIn);
    let source = &l.tree.at(&["target", "suite", "runner"]).unwrap().source;
    assert!(source.to_string().contains(SUITE_PATH), "{source}");
    let root = s.project.path();
    assert_eq!(l.includes, [root.join(SUITE_PATH), root.join(LANE)]);
    for path in [
        ".fastgate/boundaries/gone.toml",
        ".fastgate/.fastignore",
        ".fastgate/skip.toml",
        ".fastgate/local/me.toml",
    ] {
        assert!(l.declares_include(Path::new(path)).unwrap(), "{path}");
    }
    for path in [
        ".fastgate/scripts/a.toml",
        ".fastgate/other.toml",
        ".fastgate/boundaries/deep/a.toml",
    ] {
        assert!(!l.declares_include(Path::new(path)).unwrap(), "{path}");
    }
}

/// The includes are walked in order, then the folder's globs: a glob that cannot compile answers
/// with its error only once the walk reaches it, so a match before it still wins.
#[test]
fn a_glob_that_cannot_compile_answers_where_the_walk_meets_it() {
    let s = Setup::new(&[("fastgate.toml", TARGET)], &[]);
    // A fresh load for each list, so nothing one list compiled serves the next.
    let declares = |include: &[&str], path: &str| {
        let mut l = s.load(&[], &[]).expect("loads");
        l.project.general.include = include
            .iter()
            .enumerate()
            .map(|(index, glob)| Sourced {
                key: format!("general.include[{index}]"),
                ..Sourced::default_value((*glob).to_owned())
            })
            .collect();
        l.declares_include(Path::new(path))
    };
    let (good, bad) = ("conf/*.toml", "conf/[");
    let first = declares(&[good, bad], "conf/a.toml");
    assert!(first.expect("the match comes first"));
    for (include, path, at) in [
        (&[good, bad][..], "conf/a.txt", 1),
        (&[bad, good][..], "conf/a.toml", 0),
        (&[bad][..], ".fastgate/skip.toml", 0),
    ] {
        let err = declares(include, path).expect_err(path);
        assert_eq!(err.code.id, "FG2017", "{path}");
        let key = format!("`general.include[{at}]`:");
        assert!(err.cause.starts_with(&key), "{path}: {}", err.cause);
    }
}

#[test]
fn a_selection_that_is_written_stands_and_a_person_may_add_to_the_projects_target() {
    let s = Setup::new(
        &[
            ("fastgate.toml", TARGET),
            (
                SUITE_PATH,
                &format!("{SUITE_FILE}selection = \"affected\"\n"),
            ),
            (
                ".fastgate/local/me.toml",
                "[target.t]\ndescription = \"more\"\n[target.whole]\nboundary='lane'\nrunner = \"command\"\ncommand = [\"w\"]\nselection = \"default\"\n",
            ),
        ],
        &[],
    );
    let l = s.load(&[], &[]).expect("loads");
    assert_eq!(selection(&l, "suite"), SelectionKind::Affected);
    assert_eq!(selection(&l, "whole"), SelectionKind::Default);
    assert_eq!(selection(&l, "t"), SelectionKind::Default);
    let t = &l.config.model.targets["t"];
    assert_eq!(t.description.as_deref(), Some("more"));
}

#[test]
fn no_folder_an_empty_one_and_other_files_in_it_are_silent() {
    for more in [
        &[][..],
        &[(".fastgate/.gitignore", "local/\n")],
        &[
            (".fastgate/.fastignore", "# nothing\n"),
            (".fastgate/scripts/broken.toml", "= ["),
            (".fastgate/readme.md", "= ["),
        ],
    ] {
        let files: Vec<_> = [("fastgate.toml", TARGET)]
            .iter()
            .chain(more)
            .copied()
            .collect();
        let l = Setup::new(&files, &[]).load(&[], &[]).expect("loads");
        assert!(l.warnings.is_empty(), "{more:?}: {:#?}", l.warnings);
        assert_eq!(l.config.model.targets.len(), 1);
    }
}

#[test]
fn a_file_that_include_names_too_is_read_once() {
    let main = format!(
        "{TARGET}[general]\ninclude = [\".fastgate/boundaries/*.toml\", \".fastgate/local/*.toml\"]\n\
         [[rule]]\npaths = [\"main/**\"]\nowner = \"t\"\n"
    );
    let s = Setup::new(
        &[
            ("fastgate.toml", &main),
            (SUITE_PATH, SUITE_FILE),
            (".fastgate/local/me.toml", "[test]\nbudget = \"7s\"\n"),
        ],
        &[],
    );
    let l = s.load(&[], &[]).expect("loads");
    assert_eq!(l.config.model.rules.len(), 3, "one rule and two boundaries");
    assert_eq!(l.includes.len(), 2);
}

#[test]
fn a_local_file_is_one_persons_layer_over_the_project() {
    let s = Setup::new(
        &[
            (
                "fastgate.toml",
                &format!("{TARGET}[test]\nbudget = \"1s\"\n"),
            ),
            (SUITE_PATH, SUITE_FILE),
            (
                ".fastgate/local/me.toml",
                "[test]\nbudget = \"7s\"\n[target.suite]\nselection = \"default\"\n[target.mine]\nboundary='lane'\nrunner = \"command\"\ncommand = [\"m\"]\n",
            ),
            (".fastgate/local/more.toml", "[test]\nfail-fast = true\n"),
            ("fastgate.local.toml", "[test]\nthreads = 3\n"),
        ],
        &[],
    );
    let l = s.load(&[], &[]).expect("loads");
    let budget = &l.tree.at(&["test", "budget"]).unwrap().source;
    assert!(budget.to_string().contains("local/me.toml"), "{budget}");
    assert_eq!(selection(&l, "mine"), SelectionKind::OptIn);
    assert_eq!(selection(&l, "suite"), SelectionKind::Default);
    let locals = l
        .layers
        .iter()
        .filter(|layer| layer.kind == LayerKind::Local);
    assert_eq!(locals.count(), 3);
    for key in ["fail-fast", "threads"] {
        assert!(l.tree.at(&["test", key]).is_some(), "{key}");
    }
}

#[test]
fn a_key_that_two_files_of_one_person_set_is_a_fault() {
    let s = Setup::new(
        &[
            ("fastgate.toml", TARGET),
            (".fastgate/local/a.toml", "[test]\nbudget = \"7s\"\n"),
            ("fastgate.local.toml", "[test]\nbudget = \"8s\"\n"),
        ],
        &[],
    );
    let faults = s.load(&[], &[]).expect_err("set twice");
    assert_eq!(faults.len(), 1, "{faults:#?}");
    assert_eq!(faults[0].code.id, "FG2019");
}

#[test]
fn the_skip_file_holds_only_the_skip_list() {
    let s = Setup::new(
        &[
            ("fastgate.toml", TARGET),
            (
                ".fastgate/skip.toml",
                "[target.x]\nboundary='lane'\nrunner = \"rust\"\n",
            ),
        ],
        &[],
    );
    let faults = s.load(&[], &[]).expect_err("refused");
    assert_eq!(faults.len(), 1, "{faults:#?}");
    assert_eq!(faults[0].code.id, "FG2018");
    assert!(faults[0].cause.contains("[[skip]]"), "{}", faults[0].cause);
}

#[test]
fn skips_of_every_file_join() {
    let skip = |case: &str| {
        format!(
            "[[skip]]\ntarget = \"py\"\ncase = \"{case}\"\nreason = \"r\"\nuntil = 2999-01-01\n"
        )
    };
    let s = Setup::new(
        &[
            (
                "fastgate.toml",
                &format!(
                    "[general]\ninclude = ['ci.toml']\n{}[boundary.lane]\npaths=['**']\n[target.py]\nboundary='lane'\nrunner = \"pytest\"\n",
                    skip("a a")
                ),
            ),
            (".fastgate/skip.toml", &skip("b b")),
            ("ci.toml", &skip("c c")),
            (".fastgate/local/me.toml", &skip("d d")),
        ],
        &[],
    );
    let l = s.load(&[], &[]).expect("loads");
    let mut cases: Vec<_> = l.config.runs["py"]
        .left_out()
        .map(|e| e.case.as_str())
        .collect();
    cases.sort_unstable();
    assert_eq!(cases, ["a a", "b b", "c c", "d d"]);
}

#[test]
fn fastgates_own_home_is_never_read_as_a_project_folder() {
    let s = Setup::new(
        &[("fastgate.toml", TARGET), (".fastgate/local/a.toml", "= [")],
        &[],
    );
    assert!(s.load(&[], &[]).is_err(), "a project's own folder is read");
    let options = LoadOptions {
        home: Some(s.project.path().join(".fastgate")),
        ..LoadOptions::files_only(Find::Upward(s.project.path().into()))
    };
    let faults = load(&options).expect_err("no file of the home is a boundary's");
    let [fault] = &faults[..] else {
        panic!("{faults:#?}");
    };
    assert_eq!(fault.code.id, "FG2047");
    assert!(
        fault.notes.iter().any(|note| note.contains("own home")),
        "{:?}",
        fault.notes
    );
}
