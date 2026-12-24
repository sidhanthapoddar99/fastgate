//! A serial owner can retain a live child across independent groups.
use super::*;

#[test]
fn serial_server_keeps_its_adopted_helper_between_groups() {
    serial_server(false);
}

#[test]
fn serial_server_survives_an_adopted_helper_exiting_at_the_group_boundary() {
    serial_server(true);
}

/// Two targets with two files each use one server, which has started a helper. The helper ends
/// between two groups when `exiting`.
fn serial_server(exiting: bool) {
    if common::guard_off() {
        return;
    }
    let recipe = format!("share: run\n{SERVER}").replace(
        r#"echo "$$" > "$FASTGATE_DIR/startup" && exec python3 -c "import signal; signal.pause()""#,
        "exec python3 helper.py",
    );
    with_fixture(&recipe, |p, log, env| {
        let root = p.dir.path();
        common::write(
            root,
            "helper.py",
            r#"import os,signal
from pathlib import Path
d=Path(os.environ['FASTGATE_DIR'])
os.mkfifo(d/'finish')
pid=os.fork()
if pid==0:
    child=os.fork()
    if child==0:
        with (d/'finish').open() as notice:
            notice.read()
        os._exit(0)
    (d/'helper').write_text(str(child))
    os._exit(0)
os.waitpid(pid,0)
(d/'startup').write_text(str(os.getpid())+'\n')
signal.pause()
"#,
        );
        let target = format!("parallel=true\nenv={{LOG='{}'}}\n{FILES}", log.display());
        common::write(
            root,
            ".fastgate/boundaries/api.toml",
            &format!(
                "paths=['cases/**','helper.py']\nresources=['web']\n[target.a]\n{target}\n[target.b]\n{target}"
            ),
        );
        common::write(root, "cases/a.txt", "one");
        common::write(root, "cases/b.txt", "two");
        let client = if exiting {
            r#"set -eu
kill -0 "$SERVICE_PID"
echo "$SERVICE_PID" >> "$LOG"
if test "$(basename "$1")" = b.txt && mkdir "$LOG.once" 2>/dev/null; then
  echo x > "$(dirname "$PRIVATE_FILE")/finish"
fi
"#
        } else {
            r#"set -eu
pid=$(cat "$(dirname "$PRIVATE_FILE")/helper")
kill -0 "$SERVICE_PID"
kill -0 "$pid"
echo "$pid" >> "$LOG"
"#
        };
        common::write(root, "client.sh", client);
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
