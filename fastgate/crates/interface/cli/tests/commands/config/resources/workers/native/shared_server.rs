//! A serial owner can retain a live child across independent groups.
use super::*;

#[test]
fn serial_file_consumers_keep_one_live_server_until_the_last_group_ends() {
    if common::guard_off() {
        return;
    }
    with_fixture(&format!("share: run\n{SERVER}"), |p, log, env| {
        let root = p.dir.path();
        let target = format!("threads=2\nenv={{LOG='{}'}}\n{FILES}", log.display());
        common::write(
            root,
            ".fastgate/boundaries/api.toml",
            &format!(
                "paths=['cases/**']\nresources=['web']\n[target.a]\n{target}\n[target.b]\n{target}"
            ),
        );
        common::write(root, "cases/a.txt", "one");
        common::write(root, "cases/b.txt", "two");
        common::write(
            root,
            "client.sh",
            r#"set -eu
kill -0 "$SERVICE_PID"
echo "$SERVICE_PID" >> "$LOG"
"#,
        );
        common::commit(root, "keep a supervised server through both file groups");
        let (doc, out) = p.json(
            &["run", "a", "b", "--write-cap", "1073741824", "--json"],
            env,
        );
        assert!(out.status.success(), "{doc}");
        let text = fs::read_to_string(log).unwrap();
        let pid = text.lines().next().unwrap();
        assert_eq!(text, format!("{pid}\n").repeat(4));
        assert!(!Path::new("/proc").join(pid).exists());
    });
}
