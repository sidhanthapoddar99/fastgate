//! How long a run may wait before it starts.

use super::*;
use fastgate_workspace::config::{DEFAULT_TIMEOUT, Find, LoadOptions, load};

#[test]
fn a_run_may_wait_for_the_longest_limit_of_its_targets() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".git")).unwrap();
    let target = |name: &str, timeout: &str| {
        format!(
            "[target.{name}]\nboundary = 'all'\nrunner = 'command'\ncommand = ['true']\n{timeout}"
        )
    };
    let text = [
        "[boundary.all]\npaths = ['**']\n".to_owned(),
        target("short", "timeout = '1s'\n"),
        target("long", "timeout = '5m'\n"),
        target("usual", ""),
    ];
    let config = dir.path().join("fastgate.toml");
    fastgate_workspace::config::migrate::write_test_project(config, text.concat()).unwrap();
    let loaded = load(&LoadOptions::files_only(Find::Upward(dir.path().into()))).unwrap();
    let of = |names: &[&str]| {
        let names: Vec<_> = names.iter().map(|name| (*name).to_owned()).collect();
        start_budget(&loaded.config, &names)
    };
    let (second, minute) = (Duration::from_secs(1), Duration::from_secs(60));
    assert_eq!(of(&["short"]), second);
    assert_eq!(of(&["short", "long"]), 5 * minute);
    assert_eq!(of(&["long", "short"]), 5 * minute);
    assert_eq!(of(&["short", "usual"]), DEFAULT_TIMEOUT);
    assert_eq!(of(&[]), DEFAULT_TIMEOUT);
}
