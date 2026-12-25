//! A copy still ends on a disk that is too full for another command.
use super::service::project;
use super::*;

/// Its end frees what the copy holds, and a copy that stays would hold it for longer.
#[test]
fn a_copy_is_ended_on_a_full_disk() {
    const CHECK: &str = "\
paths: [client.sh]
custom:
  t:
    type: test
    run: [sh, client.sh]
    reads: []
    resources: [database.fake: { refresh: true }]
";
    // A command that ran before read the disk, and that counts for a second.
    let client = ("client.sh", "echo 1048576 > 'ROOT/left'\nsleep 1.1\n");
    project(CHECK, &[client], |p, state, env| {
        let settings = format!(
            "resources:\n  container-memory: {LIGHT_SERVICE}\nreserve:\n  disk-floor: 3%\n"
        );
        common::write(p.home.path(), ".fastgate/fastgate.yaml", &settings);
        let left = state.join("left");
        let env = [env, &[("FG_TEST_DISK_LEFT", left.to_str().unwrap())]].concat();
        let doc = passed(p, &["run", "api.t", "--json"], &env);
        assert_eq!(said(state, "made"), said(state, "drop"), "{doc:#}");
        assert_eq!(said(state, "drop").len(), 1, "{doc:#}");
        assert!(doc["diagnostics"].to_string().contains("FG8036"), "{doc:#}");
        fs::remove_file(&left).unwrap();
        passed(p, GC, &env);
        assert_eq!(said(state, "remove").len(), 1);
    });
}
