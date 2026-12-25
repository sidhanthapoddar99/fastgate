//! How long a run may wait before it starts.

use super::*;
use fastgate_workspace::config::{DEFAULT_TIMEOUT, Find, LoadOptions, load, test_project};

#[test]
fn a_run_may_wait_for_the_longest_limit_of_its_checks() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".git")).unwrap();
    let all = "paths: ['**']\ncustom:\n  \
               short: { type: test, run: ['true'], limit: 1s }\n  \
               long: { type: test, run: ['true'], limit: 5m }\n  \
               usual: { type: test, run: ['true'] }\n";
    test_project::write(dir.path(), &[("boundaries/all.yaml", all)]);
    let loaded = load(&LoadOptions::files_only(Find::Upward(dir.path().into()))).unwrap();
    let of = |names: &[&str]| {
        let names: Vec<_> = names.iter().map(|name| format!("all.{name}")).collect();
        start_budget(&loaded.config, &names)
    };
    let (second, minute) = (Duration::from_secs(1), Duration::from_secs(60));
    assert_eq!(of(&["short"]), second);
    assert_eq!(of(&["short", "long"]), 5 * minute);
    assert_eq!(of(&["long", "short"]), 5 * minute);
    assert_eq!(of(&["short", "usual"]), DEFAULT_TIMEOUT);
    assert_eq!(of(&[]), DEFAULT_TIMEOUT);
}
