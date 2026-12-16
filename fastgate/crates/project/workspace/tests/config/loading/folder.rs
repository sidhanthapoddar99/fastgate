//! The project's `.fastgate/` folder: which files load, as which layer, and what a target in it
//! starts as.

use crate::config::common::*;
use fastgate_workspace::config::de::Sourced;
use fastgate_workspace::config::{Find, LayerKind, LoadOptions, Loaded, load};
use fastgate_workspace::select::SelectionKind;
use std::path::Path;

const SUITE: &str =
    "[target.suite]\nboundary='lane'\nrunner = \"command\"\ncommand = [\"suite\"]\n";

fn selection(loaded: &Loaded, target: &str) -> SelectionKind {
    loaded.config.model.targets[target].selection
}

#[test]
fn a_folders_target_joins_without_an_include_and_runs_only_by_name() {
    let s = Setup::new(
        &[
            ("fastgate.toml", TARGET),
            (".fastgate/targets/suite.toml", SUITE),
        ],
        &[],
    );
    let l = s.load(&[], &[]).expect("loads");
    assert!(l.warnings.is_empty(), "{:#?}", l.warnings);
    assert_eq!(selection(&l, "suite"), SelectionKind::OptIn);
    assert_eq!(selection(&l, "t"), SelectionKind::Default);
    let source = &l.tree.at(&["target", "suite", "selection"]).unwrap().source;
    let source = source.to_string();
    assert!(source.contains(".fastgate/targets/suite.toml"), "{source}");
    assert_eq!(
        l.includes,
        [s.project.path().join(".fastgate/targets/suite.toml")]
    );
    for path in [
        ".fastgate/targets/gone.toml",
        ".fastgate/skip.toml",
        ".fastgate/local/me.toml",
    ] {
        assert!(l.declares_include(Path::new(path)).unwrap(), "{path}");
    }
    for path in [
        ".fastgate/scripts/a.toml",
        ".fastgate/other.toml",
        ".fastgate/targets/deep/a.toml",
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
fn a_selection_that_is_written_stands_and_a_target_of_the_main_file_keeps_its_own() {
    let s = Setup::new(
        &[
            ("fastgate.toml", TARGET),
            (
                ".fastgate/targets/a.toml",
                &format!("{SUITE}selection = \"affected\"\n[target.t]\ndescription = \"more\"\n"),
            ),
            (
                ".fastgate/targets/b.toml",
                "[target.whole]\nboundary='lane'\nrunner = \"command\"\ncommand = [\"w\"]\nselection = \"default\"\n",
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
            (".fastgate/targets/example.toml", "# nothing\n"),
            (".fastgate/scripts/broken.toml", "= ["),
            (".fastgate/targets/readme.md", "= ["),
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
        "{TARGET}[general]\ninclude = [\".fastgate/targets/*.toml\", \".fastgate/local/*.toml\"]\n\
         [[rule]]\npaths = [\"main/**\"]\nowner = \"t\"\n"
    );
    let s = Setup::new(
        &[
            ("fastgate.toml", &main),
            (
                ".fastgate/targets/suite.toml",
                &format!("[[rule]]\npaths = [\"a/**\"]\nowner = \"suite\"\n{SUITE}"),
            ),
            (".fastgate/local/me.toml", "[test]\nbudget = \"7s\"\n"),
        ],
        &[],
    );
    let l = s.load(&[], &[]).expect("loads");
    assert_eq!(l.config.model.rules.len(), 3, "two rules and one boundary");
    assert_eq!(selection(&l, "suite"), SelectionKind::OptIn);
    assert_eq!(l.includes.len(), 1);
}

#[test]
fn a_local_file_is_one_persons_layer_over_the_project() {
    let s = Setup::new(
        &[
            (
                "fastgate.toml",
                &format!("{TARGET}[test]\nbudget = \"1s\"\n"),
            ),
            (".fastgate/targets/suite.toml", SUITE),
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
                    "{}[boundary.lane]\npaths=['**']\n[target.py]\nboundary='lane'\nrunner = \"pytest\"\n",
                    skip("a a")
                ),
            ),
            (".fastgate/skip.toml", &skip("b b")),
            (".fastgate/targets/x.toml", &skip("c c")),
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
        &[
            ("fastgate.toml", TARGET),
            (".fastgate/targets/suite.toml", "= ["),
            (".fastgate/local/a.toml", "= ["),
        ],
        &[],
    );
    assert!(s.load(&[], &[]).is_err(), "a project's own folder is read");
    let options = LoadOptions {
        home: Some(s.project.path().join(".fastgate")),
        ..LoadOptions::files_only(Find::Upward(s.project.path().into()))
    };
    let l = load(&options).expect("loads");
    assert_eq!(l.config.model.targets.len(), 1);
    assert!(
        !l.declares_include(Path::new(".fastgate/local/a.toml"))
            .unwrap()
    );
}
