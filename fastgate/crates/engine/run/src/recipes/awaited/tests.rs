use super::*;
use crate::verdict_cache::Look;
use fastgate_workspace::config::{Find, LoadOptions, load, test_project};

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

/// Of a project in which all blocks but `kept` must run: which check waits for them, and which does
/// not. What a block is made from is nothing that its checks read.
#[test]
fn a_check_waits_for_the_blocks_that_it_names_or_counts() {
    let dir = tempfile::tempdir().expect("a folder");
    let write = |path: &str, text: &str| {
        let path = dir.path().join(path);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("a folder");
        std::fs::write(path, text).expect("a file");
    };
    let check =
        |name: &str, more: &str| format!("  {name}: {{ type: test, run: ['true'], {more} }}\n");
    let hides =
        |name: &str, more: &str| format!("  {name}: {{ wrap: [sh, 'tools/hide.sh'], {more} }}\n");
    let web = [
        check("named", "reads: [], recipes: [slow]"),
        check("keeps", "reads: [], recipes: [kept]"),
        check("reads", "reads: ['gen/**/*.json']"),
        check("other", "reads: ['gen/{slower,others}/**']"),
        check("top", "reads: [seed]"),
        check("sub", "reads: [web/seed]"),
    ];
    let hidden = [
        hides("always", "reads: [web/seed], reuse: false"),
        hides("hides", "reads: [web/seed]"),
    ];
    let boundary = |paths: &str, checks: &str| format!("paths: [{paths}]\ncustom:\n{checks}");
    // The last two paths could match below any folder for all that their names say.
    let web = format!(
        "language: go\ntest:\n{}{}",
        hidden.concat(),
        boundary("'web/**', '**/extra.txt', 'web/{a,b}/c.txt'", &web.concat())
    );
    // Its files count also where Git ignores them.
    let made = boundary("'gen/**/*.py'", &check("owns", "reads: []"));
    let all = boundary("'**'", &check("whole", "reads: []"));
    let block = |more: &str| format!("run: ['true']\nreads: [seed]\n{more}\n");
    write("tools/hide.sh", "part=$(cat seed)\nsh \"tools/$part.sh\"\n");
    test_project::write(
        dir.path(),
        &[
            ("recipes/first.yaml", &block("writes: [gen/first]")),
            ("recipes/aside.yaml", &block("writes: [side/made]")),
            ("recipes/built.yaml", &block("writes: [web/target/app]")),
            (
                "recipes/slow.yaml",
                &block("writes: ['gen/slow/**']\nrecipes: [first]\nlanguage: python"),
            ),
            ("recipes/kept.yaml", &block("writes: [gen/kept]")),
            ("recipes/silent.yaml", &block("")),
            ("boundaries/web.yaml", &web),
            ("boundaries/made.yaml", &made),
            ("boundaries/all.yaml", &all),
        ],
    );
    for path in [
        "gen/first",
        "gen/kept",
        "gen/slow/old",
        "side/made",
        "web/target/app",
    ] {
        write(path, "");
    }
    let options = LoadOptions::files_only(Find::Upward(dir.path().into()));
    let mut loaded = load(&options).unwrap_or_else(|faults| panic!("{faults:#?}"));
    // As a check of a language's own tests, whose config need not say what they open.
    for name in ["web.always", "web.hides"] {
        let check = loaded.project.target.get_mut(name);
        check.expect("it is there").value.says_reads = None;
    }
    let due = ["aside", "built", "first", "silent", "slow"];
    let due = due.map(|name| (name.to_owned(), String::new())).into();
    let waits = |loaded: &Loaded| {
        let checks = [
            "web.named",
            "web.keeps",
            "web.reads",
            "web.other",
            "web.top",
            "web.sub",
            "web.always",
            "web.hides",
            "made.owns",
            "all.whole",
        ];
        let look = Look::of_names(loaded, vec!["tools/hide.sh".to_owned()]);
        let moment = Moment::at(Some(&look.into()));
        let rows = awaited(loaded, (&due, &moment), checks).into_iter();
        let rows = rows.map(|(check, blocks)| {
            let blocks: Vec<_> = blocks.into_iter().collect();
            format!("{check}: {}", blocks.join(" "))
        });
        rows.collect::<Vec<_>>()
    };
    let mut want = vec![
        "all.whole: aside first slow",
        "made.owns: first slow",
        // Every file counts for one whose script hides a name. `web.always` has no pass to lose.
        "web.hides: aside built first silent slow",
        "web.named: first slow",
        "web.reads: first slow",
    ];
    assert_eq!(waits(&loaded), want);
    for folder in ["gen", "side"] {
        std::fs::remove_dir_all(dir.path().join(folder)).expect("removed");
    }
    want.push("web.top: aside first slow");
    assert_eq!(waits(&loaded), want, "the folders come to the main folder");
    // Nobody knows what a command opens that does not say it.
    let silent = loaded
        .project
        .target
        .get_mut("web.sub")
        .expect("it is there");
    silent.value.says_reads = Some(false);
    want.insert(5, "web.sub: aside built first silent slow");
    assert_eq!(waits(&loaded), want);
}
