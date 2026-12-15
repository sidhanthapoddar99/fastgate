use super::*;

fn sources<'a>(files: &[(&str, &'a str)]) -> Sources<'a> {
    let tests = files
        .iter()
        .map(|(name, _)| *name)
        .filter(|name| is_test_file(name));
    Sources {
        files: files
            .iter()
            .map(|(name, text)| ((*name).to_owned(), Some(text.as_bytes())))
            .collect(),
        tests: tests.map(str::to_owned).collect(),
        ..Sources::default()
    }
}

fn owned(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

const SHOP: [(&str, &str); 7] = [
    ("package.json", "{\"name\":\"shop\"}"),
    ("src/cart.ts", "import { price } from './price';\n"),
    ("src/price.ts", "export const price = 1;\n"),
    ("src/cart.test.ts", "import { cart } from './cart';\n"),
    ("src/price.spec.ts", "import { price } from './price';\n"),
    ("src/__tests__/other.ts", "export {};\n"),
    ("src/my file.test.ts", "export {};\n"),
];

#[test]
fn test_files_are_named_as_the_tools_name_them_by_default() {
    for test in [
        "a.test.ts",
        "b/c.spec.mjs",
        "src/__tests__/d.tsx",
        "e.test.cts",
    ] {
        assert!(is_test_file(test), "{test}");
    }
    for other in [
        "a.ts",
        "test.ts",
        "a.test.json",
        "b/c.testing.ts",
        "__tests__/d.md",
    ] {
        assert!(!is_test_file(other), "{other}");
    }
}

#[test]
fn a_near_file_ranks_one_past_its_steps_and_a_file_that_failed_ranks_first() {
    let sources = sources(&SHOP);
    let ranks = ranks(&sources, &owned(&["src/price.ts"]), &[]);
    let expected = [("src/cart.test.ts", 3), ("src/price.spec.ts", 2)];
    let expected: Steps = expected.map(|(file, n)| (file.to_owned(), n)).into();
    assert_eq!(ranks, expected);
    let failed = owned(&[
        "src/my file.test.ts adds",
        "src/__tests__/other.ts |web| x",
        "gone.test.ts",
    ]);
    let ranks = super::ranks(&sources, &owned(&["src/price.ts"]), &failed);
    assert_eq!(ranks["src/my file.test.ts"], 0);
    assert_eq!(ranks["src/__tests__/other.ts"], 0);
    assert_eq!(ranks["src/price.spec.ts"], 2);
    assert!(!ranks.contains_key("gone.test.ts"));
}

#[test]
fn a_run_with_no_change_ranks_only_what_failed() {
    let sources = sources(&SHOP);
    assert_eq!(ranks(&sources, &[], &[]), Steps::new());
    let failed = owned(&["src/cart.test.ts adds"]);
    let only: Steps = [("src/cart.test.ts".to_owned(), 0)].into();
    assert_eq!(ranks(&sources, &[], &failed), only);
}

#[test]
fn a_project_that_names_its_own_jest_sequencer_keeps_it() {
    let folder = tempfile::tempdir().expect("a folder");
    let root = folder.path();
    std::fs::create_dir(root.join(".git")).expect("a checkout's mark");
    let cwd = root.join("app");
    std::fs::create_dir(&cwd).expect("a package folder");
    let none: &[String] = &[];
    assert!(!own_jest_sequencer(root, &cwd, none));
    let flag = owned(&["--testSequencer=./mine.js"]);
    assert!(own_jest_sequencer(root, &cwd, &flag));
    std::fs::write(
        cwd.join("other.config.js"),
        "module.exports = { testSequencer: './s' };",
    )
    .expect("a config");
    assert!(own_jest_sequencer(
        root,
        &cwd,
        &owned(&["--config", "other.config.js"])
    ));
    assert!(own_jest_sequencer(
        root,
        &cwd,
        &owned(&["--config=other.config.js"])
    ));
    assert!(!own_jest_sequencer(root, &cwd, none));
    std::fs::write(
        root.join("package.json"),
        "{\"jest\":{\"testSequencer\":\"./s\"}}",
    )
    .expect("a manifest above");
    assert!(own_jest_sequencer(root, &cwd, none));
}
