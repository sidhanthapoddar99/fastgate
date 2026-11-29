//! The launcher, `fast-gate __launch <ack> <cancel> -- <command>`: the first program in a run's
//! scope. It refuses after a cancel, acknowledges, and replaces itself with the command; when the
//! command cannot be started, it writes why, so a missing program is never read as a check that
//! ran and failed.

use std::ffi::OsString;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;

/// What the launcher wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Ack {
    Started,
    Cancelled,
    Failed(String),
}

const STARTED: &str = "started";
const CANCELLED: &str = "cancelled";
const FAILED: &str = "failed ";

pub(super) fn read_ack(path: &Path) -> Option<Ack> {
    let text = std::fs::read_to_string(path).ok()?;
    let line = text.lines().next()?;
    match line {
        STARTED => Some(Ack::Started),
        CANCELLED => Some(Ack::Cancelled),
        _ => line.strip_prefix(FAILED).map(|w| Ack::Failed(w.to_owned())),
    }
}

/// `fast-gate __launch <ack> <cancel> -- <command>`: runs in the run's scope, and replaces itself
/// with the command. Returns only when it does not: 3 after a cancel or when it cannot write its
/// acknowledgement, 2 for a malformed call, 127 when the command cannot be started.
pub fn launcher(args: &[OsString]) -> i32 {
    let [ack, cancel, sep, command @ ..] = args else {
        return 2;
    };
    let (ack, cancel) = (Path::new(ack), Path::new(cancel));
    if sep != "--" || command.is_empty() {
        return 2;
    }
    if cancel.exists() {
        let _ = write_ack(ack, CANCELLED, true);
        return 3;
    }
    if write_ack(ack, STARTED, true).is_err() {
        return 3;
    }
    let err = Command::new(&command[0]).args(&command[1..]).exec();
    let _ = write_ack(ack, &format!("{FAILED}{err}"), false);
    127
}

/// Writes the acknowledgement, never through a link: the first write creates the file, and a later
/// one rewrites only that file.
fn write_ack(path: &Path, text: &str, new: bool) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    if new {
        opts.create_new(true);
    } else {
        opts.truncate(true);
    }
    opts.open(path)?.write_all(format!("{text}\n").as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(v: &[&str]) -> Vec<OsString> {
        v.iter().map(OsString::from).collect()
    }

    #[test]
    fn the_launcher_refuses_after_a_cancel_and_reports_a_command_it_cannot_start() {
        let dir = tempfile::tempdir().expect("temp");
        let (ack, cancel) = (dir.path().join("a.ack"), dir.path().join("cancel.json"));
        let (a, c) = (
            ack.to_str().expect("utf-8"),
            cancel.to_str().expect("utf-8"),
        );
        std::fs::write(&cancel, b"{}").expect("mark");
        assert_eq!(launcher(&os(&[a, c, "--", "true"])), 3);
        assert_eq!(read_ack(&ack), Some(Ack::Cancelled));
        std::fs::remove_file(&cancel).expect("unmark");
        std::fs::remove_file(&ack).expect("reset");
        assert_eq!(launcher(&os(&[a, c, "--", "/no/such/program"])), 127);
        assert!(
            matches!(read_ack(&ack), Some(Ack::Failed(_))),
            "{:?}",
            read_ack(&ack)
        );
        assert_eq!(launcher(&os(&[a, c, "true"])), 2, "no `--`");
    }

    #[test]
    fn an_acknowledgement_is_never_written_through_a_link() {
        let dir = tempfile::tempdir().expect("temp");
        let target = dir.path().join("target");
        std::fs::write(&target, b"keep").expect("write");
        let ack = dir.path().join("a.ack");
        std::os::unix::fs::symlink(&target, &ack).expect("link");
        assert!(write_ack(&ack, STARTED, true).is_err());
        assert!(write_ack(&ack, STARTED, false).is_err());
        assert_eq!(std::fs::read(&target).expect("read"), b"keep");
    }
}
