//! What a block may say, and what is refused at load.

use super::{Block, Recipes};
use crate::config::{Find, LoadOptions, Loaded, load, test_project};
use fastgate_diag::Diagnostic;
use std::collections::{BTreeMap, BTreeSet};

/// A project with the recipe `r`, whose file ends with the lines of `blocks`, and the boundary
/// `all`, whose file ends with those of `checks`.
fn loaded(blocks: &str, checks: &str) -> Result<Loaded, Vec<Diagnostic>> {
    let recipe = format!("blocks:\n{blocks}");
    let boundary = format!("paths: ['**']\n{checks}");
    let mut files = vec![("boundaries/all.yaml", boundary.as_str())];
    if !blocks.is_empty() {
        files.push(("recipes/r.yaml", &recipe));
    }
    let dir = tempfile::tempdir().unwrap();
    test_project::write(dir.path(), &files);
    load(&LoadOptions::files_only(Find::Upward(dir.path().into())))
}

fn recipes(blocks: &str) -> Recipes {
    let loaded = loaded(blocks, "").unwrap_or_else(|faults| panic!("{faults:#?}"));
    loaded.config.recipes.clone()
}

/// The line of a block with these settings.
fn line(name: &str, settings: &str) -> String {
    format!("  {name}: {{ {settings} }}\n")
}

/// The line of a block with one command, and what else `more` says.
fn block(name: &str, more: &str) -> String {
    let more = match more {
        "" => String::new(),
        more => format!(", {more}"),
    };
    line(name, &format!("run: [make], writes: [out/{name}]{more}"))
}

/// The lines of the check `all.t`, a command with `more`.
fn check(more: &str) -> String {
    format!("custom:\n  t: {{ type: test, run: [look], {more} }}\n")
}

#[test]
fn what_cannot_be_right_is_an_error_with_its_line_before_anything_runs() {
    let circle = block("a", "depends-on: [b]") + &block("b", "depends-on: [a]");
    let twice =
        line("a", "run: [x], writes: [web/**]") + &line("b", "run: [x], writes: [web/x.js]");
    let table = [
        (
            block("a", "depends-on: [b]"),
            2,
            "no recipe or block is called `r.b`; there is: r.a",
        ),
        (
            String::new(),
            3,
            "no recipe or block is called `c`; the project has no recipe",
        ),
        (circle, 2, "wait for each other: r.a → r.b → r.a"),
        (line("a", "writes: [x]"), 2, "give at least one command"),
        (
            line("a", "run: [[]], writes: [x]"),
            2,
            "the command is empty",
        ),
        (block("a.b", ""), 2, "`a.b` is not a valid block name"),
        (block("a", "env: { X: '{NO}' }"), 2, "`{NO}` has no value"),
        (block("a", "reads: [../x]"), 2, "leads outside the project"),
        (block("a", "root: ../x"), 2, "leads outside the project"),
        (
            block("a", "packages: [x]"),
            2,
            "only `language: rust` and `language: go`",
        ),
        (
            block("a", "reads: [out/a]"),
            2,
            "the block writes this itself",
        ),
        (block("a", "limit: soon"), 2, "is not a duration"),
        (twice, 3, "r.a and r.b both write `web/x.js`"),
    ];
    for (blocks, line, why) in table {
        let checks = match blocks.as_str() {
            "" => check("recipes: [c]"),
            _ => String::new(),
        };
        let faults = loaded(&blocks, &checks).expect_err(&blocks);
        let told = &faults[0];
        assert!(told.cause.contains(why), "{blocks}\n{faults:#?}");
        let at = told.location.as_ref().and_then(|at| at.line);
        assert_eq!(at, Some(line), "{blocks}\n{told:#?}");
    }
}

#[test]
fn two_blocks_share_a_folder_when_one_leaves_the_part_of_the_other_out() {
    let writes = |all: &str| {
        line("a", &format!("run: [x], reads: [in], writes: [{all}]"))
            + &line("b", "run: [x], reads: [in], writes: [web/gen/**]")
    };
    loaded(&writes("web/**, '!web/gen/**'"), "").expect("the last line wins");
    let faults = loaded(&writes("'!web/gen/**', web/**"), "").expect_err("taken in again");
    assert!(
        faults[0].cause.contains("both write `web/gen/**`"),
        "{faults:#?}"
    );
}

#[test]
fn a_block_without_writes_is_told_and_runs_each_time() {
    let loaded = loaded(&line("a", "run: [x], reads: [y]"), "").unwrap();
    assert_eq!(loaded.warnings.len(), 1, "{:?}", loaded.warnings);
    assert_eq!(loaded.warnings[0].code.id, "FG6048");
    let always = loaded.config.recipes.blocks["r.a"].always();
    assert!(always.is_some_and(|why| why.contains("no `writes`")));
}

#[test]
fn only_a_block_with_known_inputs_can_be_kept() {
    for (more, kept) in [
        ("", false),
        ("reads: [x]", true),
        ("reads: [x], reuse: false", false),
        ("language: python", true),
        ("language: rust", false),
        ("language: rust, reads: [x]", false),
        ("language: rust, packages: [x]", true),
        ("language: c", false),
        ("depends-on: [b]", false),
    ] {
        let all = recipes(&(block("a", more) + &block("b", "")));
        assert_eq!(all.blocks["r.a"].always().is_none(), kept, "{more}");
    }
}

#[test]
fn each_name_takes_its_value_and_the_project_stays_a_word_until_the_start() {
    let text = "  a:
    run: [[x, '{mode}', '{{x}}', '{project}/y'], [y, '{OUT}']]
    writes: [z]
    cleanup: [rm, '{PORT}']
    args: { mode: fast }
    env: { OUT: '{project}/{mode}' }
    request: { PORT: port }
";
    let block: Block = recipes(text).blocks["r.a"].clone();
    let given = BTreeMap::from([("PORT".to_owned(), "8080".to_owned())]);
    let filled = block.filled("/p", &given).unwrap();
    assert_eq!(
        filled.run,
        [vec!["x", "fast", "{x}", "/p/y"], vec!["y", "/p/fast"]]
    );
    assert_eq!(filled.cleanup, [["rm", "8080"]]);
    assert_eq!(filled.env["OUT"], "/p/fast");
    assert_eq!(filled.env["PORT"], "8080");
    assert_eq!(block.env["OUT"], "{project}/{mode}");
}

#[test]
fn a_check_needs_the_blocks_behind_its_own_and_a_changed_input_of_any_selects_it() {
    let blocks = [
        line(
            "data",
            "run: [sh, clean.sh], writes: [out/data], reads: [words.csv], root: tools",
        ),
        block("wasm", "reads: [lib.rs], depends-on: [data]"),
        block("icons", "reads: [icons/**]"),
    ]
    .concat();
    let checks = check("recipes: [r.wasm]")
        + "  types: { type: typecheck, run: [look], recipes: [r.icons] }\n";
    let loaded = loaded(&blocks, &checks).unwrap_or_else(|faults| panic!("{faults:#?}"));
    let recipes = &loaded.config.recipes;
    let needed = recipes.needed(["all.t"]);
    assert_eq!(needed, BTreeSet::from(["r.data", "r.wasm"]));
    assert_eq!(recipes.in_order(&needed), ["r.data", "r.wasm"]);
    let made = |name: &str| {
        let made = &loaded.config.model.targets[name].made_from;
        made.iter().map(|at| at.glob.as_str()).collect::<Vec<_>>()
    };
    assert_eq!(made("all.t"), ["words.csv", "tools/clean.sh", "lib.rs"]);
    assert_eq!(made("all.types"), ["icons/**"]);
}

#[test]
fn a_block_that_names_no_input_is_behind_every_change() {
    for (more, made) in [
        ("", &["**"][..]),
        ("reads: [x]", &["x"]),
        (
            "reads: [x], language: python",
            &["x", "**/*.py", "**/*.pyi"],
        ),
        ("language: python", &["**"]),
    ] {
        let loaded = loaded(&block("a", more), &check("recipes: [r.a]"))
            .unwrap_or_else(|why| panic!("{why:#?}"));
        let from = &loaded.config.model.targets["all.t"].made_from;
        let from: Vec<_> = from.iter().map(|at| at.glob.as_str()).collect();
        assert_eq!(from, made, "{more}");
    }
}

#[test]
fn who_names_a_file_of_a_recipe_waits_for_that_recipe() {
    let made = block("a", "reads: [in]");
    let reader = |more: &str| made.clone() + &block("b", more);
    let block_waits = Some("its `depends-on` names `r.a`");
    for (blocks, checks, how) in [
        (reader("reads: [out/a]"), String::new(), block_waits),
        (reader("reads: [out/a/x/**]"), String::new(), block_waits),
        (
            reader("reads: [out/a], depends-on: [a]"),
            String::new(),
            None,
        ),
        (reader("reads: [out/**]"), String::new(), None),
        (
            made.clone(),
            check("reads: [out/a]"),
            Some("its `recipes` name `r.a`"),
        ),
        (made.clone(), check("reads: [out/a], recipes: [r.a]"), None),
        (
            reader("depends-on: [a]"),
            check("reads: [out/a], recipes: [r.b]"),
            None,
        ),
    ] {
        match (loaded(&blocks, &checks), how) {
            (Ok(_), None) => {}
            (Err(faults), Some(how)) => {
                assert!(faults[0].cause.contains(how), "{faults:#?}");
                assert!(faults[0].location.is_some(), "{faults:#?}");
            }
            (got, _) => panic!("{blocks}{checks}: {:?}", got.map(|_| ())),
        }
    }
}

#[test]
fn ram_folder_is_private_to_one_block_and_outside_all_published_outputs() {
    let step = |path: &str, more: &str| {
        block(
            "a",
            &format!("env: {{ BUILD: '{path}' }}, ram-folder: {{ variable: BUILD }}{more}"),
        )
    };
    let valid = step("{project}/target/scratch", "");
    let a = recipes(&valid);
    assert_eq!(a.blocks["r.a"].ram_folder.as_deref(), Some("BUILD"));
    for (body, why) in [
        (step("../outside", ""), "inside the checkout"),
        (step("/tmp/other", ""), "inside the checkout"),
        (step("out/a", ""), "published"),
        (step("out", ""), "published"),
        (step("work", ", export: [BUILD]"), "cannot export"),
        (step("work", ", args: { BUILD: x }"), "alone"),
        (block("a", "ram-folder: { variable: BUILD }"), "env"),
        (
            format!(
                "{valid}{}",
                block(
                    "b",
                    "env: { WORK: target/scratch/sub }, ram-folder: { variable: WORK }"
                )
            ),
            "overlap",
        ),
    ] {
        let errors = loaded(&body, "").expect_err("bad folder");
        assert!(
            errors.iter().any(|d| d.cause.contains(why)),
            "{body}: {errors:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_link_made_since_configuration_cannot_redirect_a_recipe_folder() {
    let config = recipes(&block(
        "a",
        "env: { WORK: 'target/scratch' }, ram-folder: { variable: WORK }",
    ));
    let block = &config.blocks["r.a"];
    let root = tempfile::tempdir().unwrap();
    assert!(block.ram_directory(root.path()).is_ok());
    std::os::unix::fs::symlink(root.path(), root.path().join("target")).unwrap();
    assert!(block.ram_directory(root.path()).is_err());
}
