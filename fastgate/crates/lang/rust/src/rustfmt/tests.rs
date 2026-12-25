use super::*;
use crate::inputs::parsed_below;

fn unit() -> Unit {
    Unit {
        name: "format".into(),
        tool: Tool::Rustfmt,
        root: String::new(),
        paths: Vec::new(),
        args: Vec::new(),
        version: String::new(),
        launcher: Vec::new(),
        executable: None,
        project_file: None,
        clippy: Default::default(),
        incremental: false,
    }
}

#[test]
fn a_batch_that_panicked_or_failed_ends_the_unit_without_a_pass() {
    let format = unit();
    let batches: Vec<usize> = (0..6).collect();
    for lanes in [1, 4] {
        let answers = side_by_side(&format, &batches, lanes, |batch| Ok(*batch));
        assert_eq!(answers.expect("every batch was checked"), batches);
        let fault = |check: fn(&usize) -> invoke::Result<usize>| {
            let ended = side_by_side(&format, &batches, lanes, check);
            ended.expect_err("one batch has no answer").cause
        };
        let panicked = fault(|batch| {
            assert_ne!(*batch, 2, "simulated");
            Ok(*batch)
        });
        assert_eq!(panicked, "format: rustfmt stopped without a result");
        let failed = fault(|batch| match batch {
            2 => Err(invoke::unreadable(&unit(), "failed")),
            _ => Ok(*batch),
        });
        assert_eq!(failed, "format: rustfmt failed");
    }
}

/// Reading the manifests again for each file took longer than rustfmt itself.
#[test]
fn the_files_of_a_folder_share_one_look_at_its_configs() {
    let tmp = tempfile::tempdir().unwrap();
    let root = fastgate_base::path::canonical(tmp.path()).unwrap();
    std::fs::create_dir_all(root.join("a/src/deep")).unwrap();
    for (name, text) in [
        ("Cargo.toml", "[workspace]\nmembers = ['a']\n"),
        ("a/Cargo.toml", "[package]\nname = 'a'\n"),
        ("a/src/deep/rustfmt.toml", "edition = '2024'\n"),
    ] {
        std::fs::write(root.join(name), text).unwrap();
    }
    let unit = unit();
    let looks = |files: &[String], scope: Scope<'_>| {
        let before = parsed_below(&root);
        let sources = sources(&unit, &root, files, scope).unwrap();
        (sources, parsed_below(&root) - before)
    };
    let two = ["a/src/f0.rs", "a/src/deep/f0.rs"].map(str::to_owned);
    let many = |folder: &'static str| (0..50).map(move |at| format!("{folder}/f{at}.rs"));
    let many: Vec<_> = many("a/src").chain(many("a/src/deep")).collect();
    let (few, once) = looks(&two, Scope::Full);
    let (all, again) = looks(&many, Scope::Full);
    assert_eq!((few.len(), all.len()), (2, 100));
    assert_eq!(again, once, "configs parsed for 100 files as for two");
    let manifest = RustfmtEdition::Manifest(root.join("a/Cargo.toml"));
    assert!(all[..50].iter().all(|source| source.edition == manifest));
    assert!(
        all[50..]
            .iter()
            .all(|source| source.edition == RustfmtEdition::Config)
    );

    let changes = |name: &str| BTreeSet::from([name.to_owned()]);
    let edited = changes("a/src/f7.rs");
    assert_eq!(looks(&many, Scope::Changed(&edited)).0.len(), 1);
    let config = changes("a/src/deep/rustfmt.toml");
    let (reached, _) = looks(&many, Scope::Changed(&config));
    assert_eq!(
        reached,
        all[50..],
        "a changed config reaches its folder's files"
    );
}
