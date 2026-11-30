use crate::common::{Sample, code, guard_off, stdout};
use std::os::unix::fs::PermissionsExt;

#[test]
fn guard_and_queue_manager_calls_receive_the_target_start_budget() {
    if guard_off() {
        return;
    }
    let s = Sample::new();
    std::fs::write(
        s.dir.path().join("fast-gate.toml"),
        "[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\ntimeout = \"30s\"\n",
    )
    .expect("config");
    let dir = s.dir.path().join("bin");
    std::fs::create_dir(&dir).expect("shims");
    for tool in ["systemctl", "busctl"] {
        let file = dir.join(tool);
        std::fs::write(
            &file,
            r#"#!/bin/sh
case "$*" in
  '--user show -p ControlGroupId -- -.slice')
    budget=$SYSTEMD_BUS_TIMEOUT ;;
  *' StartTransientUnit '*)
    budget=${2#--timeout=} ;;
  *) PATH="$FG_REAL_PATH" exec "${0##*/}" "$@" ;;
esac
case "$budget" in
  *us) micros=${budget%us} ;;
  *) exit 82 ;;
esac
[ "$micros" -gt 15000000 ] && [ "$micros" -le 30000000 ] || exit 83
PATH="$FG_REAL_PATH" exec "${0##*/}" "$@"
"#,
        )
        .expect("write manager shim");
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o700)).expect("executable");
    }
    let real_path = std::env::var("PATH").expect("PATH");
    let path = format!("{}:{real_path}", dir.display());
    let out = s.run_env(
        &["run", "t", "--json"],
        &[("PATH", &path), ("FG_REAL_PATH", &real_path)],
    );
    assert_eq!(code(&out), 0, "{}", stdout(&out));
}
