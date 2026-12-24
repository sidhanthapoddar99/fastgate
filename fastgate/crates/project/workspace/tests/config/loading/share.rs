//! The old `[share]`, which nothing reads any more, and which stops no run.

use crate::config::common::*;

const TARGET: &str = "\
[boundary.lane]
paths = ['**']
[target.suite]
boundary = 'lane'
runner = 'pytest'
";

/// It held for one project or for one checkout. One warning speaks for every file it stands in and
/// says what bounds a run now.
#[test]
fn an_old_share_changes_nothing_and_is_told_once() {
    let bare = Setup::new(&[("fastgate.toml", TARGET)], &[]);
    let bare = bare.load(&[], &[]).expect("loads");
    assert_eq!(bare.warnings, []);

    let project = format!("[share]\ncpu = '50%'\nmemory = '8GiB'\n{TARGET}");
    // A value that was refused before is no longer read either.
    let local = "share = { cpu = 'many' }\n";
    let extra = r#"{"share": {"memory": "1GiB"}}"#;
    let files = [
        ("fastgate.toml", project.as_str()),
        ("fastgate.local.toml", local),
        ("fastgate.extra.json", extra),
    ];
    let loaded = Setup::new(&files, &[("fastgate.toml", "[share]\ncpu = '1'\n")]);
    let loaded = loaded.load(&[], &[]).expect("loads");
    assert_eq!(loaded.config, bare.config);
    let [warning] = loaded.warnings.as_slice() else {
        panic!("one warning: {:#?}", loaded.warnings);
    };
    assert_eq!(warning.code.id, "FG2033");
    let told = "`[share]` is no longer read in 4 files: a run may use the whole machine except what \
                `[reserve]` in the global config keeps free";
    assert_eq!(warning.cause, told);
    assert_eq!(warning.code.next, Some("fastgate config migrate"));
    for by_hand in ["config migrate --global", "fastgate.extra.json"] {
        let told = warning.notes.iter().any(|note| note.contains(by_hand));
        assert!(told, "{by_hand}: {:?}", warning.notes);
    }
}
