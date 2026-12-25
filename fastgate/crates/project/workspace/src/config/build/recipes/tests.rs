//! What a block may say, and what is refused at load.

use super::{Block, Recipes};
use crate::config::{Find, LoadOptions, Loaded, load};
use fastgate_diag::Diagnostic;
use std::collections::{BTreeMap, BTreeSet};

fn loaded(text: &str, targets: &str) -> Result<Loaded, Vec<Diagnostic>> {
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("fastgate.toml");
    std::fs::write(&main, text).unwrap();
    let boundaries = dir.path().join(".fastgate/boundaries");
    std::fs::create_dir_all(&boundaries).unwrap();
    let all = format!("paths = ['**']\n{targets}");
    std::fs::write(boundaries.join("all.toml"), all).unwrap();
    load(&LoadOptions::files_only(Find::File(main)))
}

fn recipes(text: &str) -> Recipes {
    let loaded = loaded(text, "").unwrap_or_else(|faults| panic!("{faults:#?}"));
    loaded.config.recipes.clone()
}

/// A block with one command, and what else `more` says.
fn block(name: &str, more: &str) -> String {
    format!("[recipe.\"{name}\"]\nrun = [['make']]\nwrites = ['out/{name}']\n{more}\n")
}

#[test]
fn what_cannot_be_right_is_an_error_with_its_line_before_anything_runs() {
    let target = "[target.t]\nrunner = 'command'\ncommand = ['true']\nrecipes = ['c']\n";
    let circle = [
        block("a", "depends-on = ['b']"),
        block("b", "depends-on = ['a']"),
    ]
    .concat();
    let table = [
        (block("a", "depends-on = ['b']"), 4, "no recipe or block is called `b`; there is: a"),
        (String::new(), 5, "no recipe or block is called `c`; the project has no recipe"),
        (circle, 4, "wait for each other: a → b → a"),
        ("[recipe.a]\nwrites = ['x']".into(), 1, "give at least one command"),
        ("[recipe.a]\nrun = [[]]\nwrites = ['x']".into(), 2, "the command is empty"),
        (block("a.b.c", ""), 1, "`b.c` is not a valid block name"),
        (block("a", "env = { X = '{NO}' }"), 1, "`{NO}` has no value"),
        (block("a", "reads = ['../x']"), 4, "leads outside the project"),
        (block("a", "root = '../x'"), 4, "leads outside the project"),
        (block("a", "packages = ['x']"), 4, "only `language: rust` and `language: go`"),
        (block("a", "reads = ['out/a']"), 4, "the block writes this itself"),
        (block("a", "limit = 'soon'"), 4, "is not a duration"),
        (
            "[recipe.a]\nrun = [['x']]\nwrites = ['web/**']\n[recipe.b]\nrun = [['x']]\nwrites = ['web/x.js']".into(),
            6,
            "a and b both write `web/x.js`",
        ),
    ];
    for (text, line, why) in table {
        let targets = if text.is_empty() { target } else { "" };
        let faults = loaded(&text, targets).expect_err(&text);
        let told = &faults[0];
        assert!(told.cause.contains(why), "{text}\n{faults:#?}");
        let at = told.location.as_ref().and_then(|at| at.line);
        assert_eq!(at, Some(line), "{text}\n{told:#?}");
    }
}

#[test]
fn two_blocks_share_a_folder_when_one_leaves_the_part_of_the_other_out() {
    let writes = |all: &str| {
        let first = format!("[recipe.a]\nrun = [['x']]\nreads = ['in']\nwrites = [{all}]\n");
        first + "[recipe.b]\nrun = [['x']]\nreads = ['in']\nwrites = ['web/gen/**']\n"
    };
    loaded(&writes("'web/**', '!web/gen/**'"), "").expect("the last line wins");
    let faults = loaded(&writes("'!web/gen/**', 'web/**'"), "").expect_err("taken in again");
    assert!(
        faults[0].cause.contains("both write `web/gen/**`"),
        "{faults:#?}"
    );
}

#[test]
fn a_block_without_writes_is_told_and_runs_each_time() {
    let loaded = loaded("[recipe.a]\nrun = [['x']]\nreads = ['y']", "").unwrap();
    assert_eq!(loaded.warnings.len(), 1, "{:?}", loaded.warnings);
    assert_eq!(loaded.warnings[0].code.id, "FG6048");
    let always = loaded.config.recipes.blocks["a"].always();
    assert!(always.is_some_and(|why| why.contains("no `writes`")));
}

#[test]
fn only_a_block_with_known_inputs_can_be_kept() {
    for (more, kept) in [
        ("", false),
        ("reads = ['x']", true),
        ("reads = ['x']\nreuse = false", false),
        ("language = 'python'", true),
        ("language = 'rust'", false),
        ("language = 'rust'\nreads = ['x']", false),
        ("language = 'rust'\npackages = ['x']", true),
        ("language = 'c'", false),
        ("depends-on = ['b']", false),
    ] {
        let all = recipes(&(block("a", more) + &block("b", "")));
        assert_eq!(all.blocks["a"].always().is_none(), kept, "{more}");
    }
}

#[test]
fn each_name_takes_its_value_and_the_project_stays_a_word_until_the_start() {
    let text = "[recipe.a]\nrun = [['x', '{mode}', '{{x}}', '{project}/y'], ['y', '{OUT}']]\n\
                writes = ['z']\nwrap = ['w']\ncleanup = [['rm', '{PORT}']]\n\
                args = { mode = 'fast' }\nenv = { OUT = '{project}/{mode}' }\n\
                request = { PORT = 'port' }\n";
    let block: Block = recipes(text).blocks["a"].clone();
    let given = BTreeMap::from([("PORT".to_owned(), "8080".to_owned())]);
    let filled = block.filled("/p", &given).unwrap();
    assert_eq!(
        filled.run,
        [
            vec!["w", "x", "fast", "{x}", "/p/y"],
            vec!["w", "y", "/p/fast"]
        ]
    );
    assert_eq!(filled.cleanup, [["rm", "8080"]]);
    assert_eq!(filled.env["OUT"], "/p/fast");
    assert_eq!(filled.env["PORT"], "8080");
    assert_eq!(block.env["OUT"], "{project}/{mode}");
}

#[test]
fn a_target_needs_the_blocks_behind_its_own_and_a_changed_input_of_any_selects_it() {
    let text = [
        block("data", "reads = ['words.csv']\nroot = 'tools'")
            .replace("'make'", "'sh', 'clean.sh'"),
        block("wasm", "reads = ['lib.rs']\ndepends-on = ['data']"),
        block("icons", "reads = ['icons/**']"),
    ]
    .concat();
    let targets = "[target.t]\nrunner = 'command'\ncommand = ['true']\nrecipes = ['wasm']\n\
                   [target.types]\nrunner = 'mypy'\nrung = 'typecheck'\nversion = '1.11.0'\nrecipes = ['icons']\n";
    let loaded = loaded(&text, targets).unwrap_or_else(|faults| panic!("{faults:#?}"));
    let recipes = &loaded.config.recipes;
    let needed = recipes.needed(["t"]);
    assert_eq!(needed, BTreeSet::from(["data", "wasm"]));
    assert_eq!(recipes.in_order(&needed), ["data", "wasm"]);
    let made = |name: &str| {
        let made = &loaded.config.model.targets[name].made_from;
        made.iter().map(|at| at.glob.as_str()).collect::<Vec<_>>()
    };
    assert_eq!(made("t"), ["words.csv", "tools/clean.sh", "lib.rs"]);
    assert_eq!(made("types"), ["icons/**"]);
}

#[test]
fn a_block_that_names_no_input_is_behind_every_change() {
    for (more, made) in [
        ("", &["**"][..]),
        ("reads = ['x']", &["x"]),
        (
            "reads = ['x']\nlanguage = 'python'",
            &["x", "**/*.py", "**/*.pyi"],
        ),
        ("language = 'python'", &["**"]),
    ] {
        let targets = "[target.t]\nrunner = 'command'\ncommand = ['true']\nrecipes = ['a']\n";
        let loaded = loaded(&block("a", more), targets).unwrap_or_else(|why| panic!("{why:#?}"));
        let from = &loaded.config.model.targets["t"].made_from;
        let from: Vec<_> = from.iter().map(|at| at.glob.as_str()).collect();
        assert_eq!(from, made, "{more}");
    }
}

#[test]
fn who_names_a_file_of_a_recipe_waits_for_that_recipe() {
    let made = block("a", "reads = ['in']");
    let target =
        |more: &str| format!("[target.t]\nrunner = 'command'\ncommand = ['true']\n{more}\n");
    let reader = |more: &str| made.clone() + &block("b", more);
    for (text, targets, how) in [
        (
            reader("reads = ['out/a']"),
            String::new(),
            Some("its `depends-on` names `a`"),
        ),
        (
            reader("reads = ['out/a/x/**']"),
            String::new(),
            Some("its `depends-on` names `a`"),
        ),
        (
            reader("reads = ['out/a']\ndepends-on = ['a']"),
            String::new(),
            None,
        ),
        (reader("reads = ['out/**']"), String::new(), None),
        (
            made.clone(),
            target("reads = ['out/a']"),
            Some("its `recipes` name `a`"),
        ),
        (
            made.clone(),
            target("reads = ['out/a']\nrecipes = ['a']"),
            None,
        ),
        (
            reader("depends-on = ['a']"),
            target("reads = ['out/a']\nrecipes = ['b']"),
            None,
        ),
    ] {
        match (loaded(&text, &targets), how) {
            (Ok(_), None) => {}
            (Err(faults), Some(how)) => {
                assert!(faults[0].cause.contains(how), "{faults:#?}");
                assert!(faults[0].location.is_some(), "{faults:#?}");
            }
            (got, _) => panic!("{text}{targets}: {:?}", got.map(|_| ())),
        }
    }
}
