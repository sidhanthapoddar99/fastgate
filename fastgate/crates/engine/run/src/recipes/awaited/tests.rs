use super::*;
use crate::verdict_cache::Look;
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

/// Of a project in which all blocks but `kept` must run: which target waits for them, and which does
/// not. What a block is made from is nothing that its targets read.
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
    let hides =
        |name: &str, more: &str| target(name, more).replace("'true'", "'sh', 'tools/hide.sh'");
    let block = |name: &str, more: &str| {
        format!("[recipe.{name}]\nrun = [['true']]\nreads = ['seed']\n{more}\n")
    };
    let recipes = [
        block("first", "writes = ['gen/first']"),
        block("aside", "writes = ['side/made']"),
        block("built", "writes = ['web/target/app']"),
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
        hides("always", "reads = ['web/seed']\ncache-inputs = 'never'"),
        hides("hides", "reads = ['web/seed']"),
    ];
    write("tools/hide.sh", "part=$(cat seed)\nsh \"tools/$part.sh\"\n");
    write("fastgate.toml", &recipes.concat());
    for path in [
        "gen/first",
        "gen/kept",
        "gen/slow/old",
        "side/made",
        "web/target/app",
    ] {
        write(path, "");
    }
    for (name, paths, targets) in [
        // The last two paths could match below any folder for all that their names say.
        (
            "web",
            "web/**', '**/extra.txt', 'web/{a,b}/c.txt",
            web.concat(),
        ),
        // Its files count also where Git ignores them.
        ("made", "gen/**/*.py", target("owns", "")),
        ("all", "**", target("whole", "")),
    ] {
        let path = format!(".fastgate/boundaries/{name}.toml");
        write(&path, &format!("paths = ['{paths}']\n{targets}"));
    }
    let options = LoadOptions::files_only(Find::File(dir.path().join("fastgate.toml")));
    let mut loaded = load(&options).unwrap_or_else(|faults| panic!("{faults:#?}"));
    let due = ["aside", "built", "first", "silent", "slow"];
    let due = due.map(|name| (name.to_owned(), String::new())).into();
    let waits = |loaded: &Loaded| {
        let targets = [
            "named", "keeps", "reads", "other", "top", "sub", "owns", "whole", "always", "hides",
        ];
        let look = Look::of_names(loaded, vec!["tools/hide.sh".to_owned()]);
        let moment = Moment::at(Some(&look.into()));
        let rows = awaited(loaded, (&due, &moment), targets).into_iter();
        let rows = rows.map(|(target, blocks)| {
            let blocks: Vec<_> = blocks.into_iter().collect();
            format!("{target}: {}", blocks.join(" "))
        });
        rows.collect::<Vec<_>>()
    };
    let mut want = vec![
        // Every file counts for one whose script hides a name. `always` has no pass to lose.
        "hides: aside built first silent slow",
        "named: first slow",
        "owns: first slow",
        "reads: first slow",
        "whole: aside first slow",
    ];
    assert_eq!(waits(&loaded), want);
    for folder in ["gen", "side"] {
        std::fs::remove_dir_all(dir.path().join(folder)).expect("removed");
    }
    want.insert(4, "top: aside first slow");
    assert_eq!(waits(&loaded), want, "the folders come to the main folder");
    // Nobody knows what a command opens that does not say it.
    let silent = loaded.project.target.get_mut("sub").expect("it is there");
    silent.value.says_reads = Some(false);
    want.insert(4, "sub: aside built first silent slow");
    assert_eq!(waits(&loaded), want);
}
