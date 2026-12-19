//! Only the write-cap fixtures ask for these facts. Capture them at the
//! failed read, before the launcher retires its children and exits.

use super::Task;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

pub(super) fn record(pid: u32, expected: &Task) {
    let Some(path) = std::env::var_os("FG_TEST_WRITE_COUNTER_FACTS") else {
        return;
    };
    let denied = facts(pid);
    let stat = fs::read(format!("/proc/{pid}/stat"));
    let same = stat
        .ok()
        .and_then(|s| Task::parse(&s))
        .is_some_and(|task| task.started == expected.started && task.parent == expected.parent);
    let denied = if same { &denied } else { "gone or changed" };
    let reader = facts(std::process::id());
    let scope = line("/proc/sys/kernel/yama/ptrace_scope");
    // The supervisor shortens long errors. Keep these facts separate
    // from the verdict, in a new private file owned by the fixture.
    let path = std::path::Path::new(&path);
    if path.is_absolute()
        && let Ok(mut file) = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(path)
    {
        let _ = writeln!(
            file,
            "ptrace_scope={scope}\ndenied {pid} {denied}\nreader {} {reader}",
            std::process::id()
        );
    }
}

fn line(path: &str) -> String {
    fs::read_to_string(path)
        .map(|s| s.trim().escape_debug().to_string())
        .unwrap_or_else(|e| e.to_string())
}

fn facts(pid: u32) -> String {
    let status = fs::read_to_string(format!("/proc/{pid}/status"))
        .map(|rows| fields(&rows))
        .unwrap_or_else(|e| e.to_string());
    let cgroup = line(&format!("/proc/{pid}/cgroup"));
    // A non-dumpable process can have the same UID but a root-owned io file.
    let owner = fs::metadata(format!("/proc/{pid}/io"))
        .map(|m| m.uid().to_string())
        .unwrap_or_else(|e| e.to_string());
    // The kernel's task flags tell a task on its way out, whose io is root-owned once it has
    // dropped its memory map, from a live one that is not dumpable.
    let flags = fs::read(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|stat| {
            fastgate_base::proc::Stat::parse_bytes(&stat)?
                .flags()
                .map(|flags| format!("{flags:#x}"))
        })
        .unwrap_or_else(|| "unread".into());
    format!("{status} flags={flags} io_owner={owner} cgroup={cgroup}")
}

fn fields(status: &str) -> String {
    status
        .lines()
        .filter_map(|row| {
            let (key, values) = row.split_once(':')?;
            matches!(
                key,
                "State" | "Uid" | "Gid" | "PPid" | "NoNewPrivs" | "CapEff"
            )
            .then(|| {
                format!(
                    "{key}={}",
                    values.split_whitespace().collect::<Vec<_>>().join("/")
                )
            })
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn only_the_requested_status_fields_leave_the_fixture() {
    let rows = "Name:\tprivate\nState:\tR (running)\nPPid:\t3\nUid:\t1\t1\t1\t1\nGid:\t2\t2\t2\t2\nCapEff:\t0000\nNoNewPrivs:\t0\nGroups:\t9\n";
    assert_eq!(
        fields(rows),
        "State=R/(running) PPid=3 Uid=1/1/1/1 Gid=2/2/2/2 CapEff=0000 NoNewPrivs=0"
    );
}
