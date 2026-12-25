use super::*;
use fastgate_workspace::config::{Find, LoadOptions, load};

#[test]
fn a_glob_gives_a_path_that_it_names() {
    for (glob, path) in [
        ("gen/**", "gen/x"),
        ("gen/**/*.json", "gen/x/x.json"),
        ("a/v[0-9].js", "a/v9.js"),
    ] {
        assert_eq!(examples(glob), [path]);
    }
    assert_eq!(examples("gen/"), ["gen", "gen/x"]);
    assert_eq!(choices("a/{b,{c,d}e}/f"), ["a/b/f", "a/ce/f", "a/de/f"]);
    assert_eq!(choices("a/{b"), ["a/{b"]);
}

/// Of a project in which `aside` and `slow` must run: which target waits for them, and which does not.
/// What a block is made from is nothing that its targets read.
#[test]
fn a_target_waits_for_the_blocks_that_it_names_or_counts() {
    let dir = tempfile::tempdir().expect("a folder");
    let write = |path: &str, text: &str| {
        let path = dir.path().join(path);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("a folder");
        std::fs::write(path, text).expect("a file");
    };
    let target = |name: &str, more: &str| {
        format!("[target.{name}]\nrunner = 'command'\ncommand = ['true']\n{more}\n")
    };
    let block = |name: &str, more: &str| {
        format!("[recipe.{name}]\nrun = [['true']]\nreads = ['seed']\n{more}\n")
    };
    let recipes = [
        block("first", "writes = ['gen/first']"),
        block("aside", "writes = ['side/made']"),
        block(
            "slow",
            "writes = ['gen/slow/**']\ndepends-on = ['first']\nlanguage = 'python'",
        ),
        block("kept", "writes = ['gen/kept']"),
        block("silent", ""),
    ];
    let web = [
        target("named", "recipes = ['slow']"),
        target("keeps", "recipes = ['kept']"),
        target("reads", "reads = ['gen/**/*.json']"),
        target("other", "reads = ['gen/{slower,others}/**']"),
        target("top", "reads = ['seed']"),
        target("sub", "reads = ['web/seed']"),
    ];
    write("fastgate.toml", &recipes.concat());
    for path in ["gen/first", "gen/kept", "gen/slow/old", "side/made"] {
        write(path, "");
    }
    for (name, paths, targets) in [
        ("web", "web/**", web.concat()),
        ("made", "gen/**", target("owns", "")),
        ("all", "**", target("whole", "")),
    ] {
        let path = format!(".fastgate/boundaries/{name}.toml");
        write(&path, &format!("paths = ['{paths}']\n{targets}"));
    }
    let options = LoadOptions::files_only(Find::File(dir.path().join("fastgate.toml")));
    let loaded = load(&options).unwrap_or_else(|faults| panic!("{faults:#?}"));
    let due = ["aside", "first", "slow", "silent"].map(|name| (name.to_owned(), String::new()));
    let waits = |ignores: bool| {
        let ignored = |paths: &BTreeSet<String>| match ignores {
            true => paths.clone(),
            false => BTreeSet::new(),
        };
        let targets = [
            "named", "keeps", "reads", "other", "top", "sub", "owns", "whole",
        ];
        let found = awaited(&loaded, &due.clone().into(), targets, ignored);
        let rows = found.into_iter().map(|(target, blocks)| {
            let blocks: Vec<_> = blocks.into_iter().collect();
            format!("{target}: {}", blocks.join(" "))
        });
        rows.collect::<Vec<_>>()
    };
    let by_name = ["named: first slow", "reads: first slow"];
    assert_eq!(waits(true), by_name, "Git ignores what they write");
    let all = [
        by_name[0],
        "owns: first slow",
        by_name[1],
        "whole: aside first slow",
    ];
    assert_eq!(waits(false), all, "Git lists what they write");
    for folder in ["gen", "side"] {
        std::fs::remove_dir_all(dir.path().join(folder)).expect("removed");
    }
    let cold = [by_name[0], by_name[1], "top: aside first slow"];
    assert_eq!(waits(true), cold, "their folders come to the main folder");
}
