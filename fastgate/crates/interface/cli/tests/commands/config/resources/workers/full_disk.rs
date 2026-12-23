//! A service still ends on a disk that is too full for another command.
use super::*;

/// Its stop frees what the service holds, and a service that stays up would hold it for longer.
#[test]
fn a_service_is_stopped_on_a_full_disk() {
    let stop =
        "stop:\n  - run: [sh, -c, 'touch \"$STOPPED\"']\n    env: {STOPPED: 'ROOT/stopped'}\n";
    let root = tempfile::tempdir().unwrap();
    let recipe = PRIVATE.replace("stop: []\n", stop);
    let recipe = recipe.replace("ROOT", root.path().to_str().unwrap());
    with_fixture(&recipe, |p, _, env| {
        let config = p.home.path().join(".fastgate/fastgate.toml");
        let settings = fs::read_to_string(&config).unwrap() + "[reserve]\ndisk-floor = '6%'\n";
        fs::write(config, settings).unwrap();
        let left = root.path().join("left");
        // A command that ran before read the disk, and that counts for a second.
        let fills = format!("echo 1048576 > '{}'\nsleep 1.1\n", left.display());
        common::write(p.dir.path(), "client.sh", &fills);
        common::commit(p.dir.path(), "a test that fills the disk");
        let env = [env, &[("FG_TEST_DISK_LEFT", left.to_str().unwrap())]].concat();
        let (doc, out) = p.json(&["run", "a", "--json"], &env);
        assert!(out.status.success(), "{doc:#}");
        assert!(root.path().join("stopped").exists(), "{doc:#}");
        assert!(doc["diagnostics"].to_string().contains("FG8036"), "{doc:#}");
    });
}
