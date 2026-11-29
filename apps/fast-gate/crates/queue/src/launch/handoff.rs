//! A timed spawn starts a short gate process. It cannot enter the payload until the caller
//! commits the handoff. Dropping a pending handoff revokes it even if spawn returns much later.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::Duration;

const START: &str = r#"
    gate=$1
    shift
    for ((i=0; i<1000; i++)); do
        [[ -d "$gate" ]] || exit 3
        if [[ -f "$gate/allow" ]]; then
            shopt -s execfail
            if command -v -- "$1" >/dev/null 2>&1; then
                exec -- "$@"
            fi
            : > "$gate/exec-failed"
            exit 3
        fi
        sleep 0.01
    done
    exit 3
"#;

enum Phase {
    Waiting(PathBuf),
    Allowed(PathBuf),
}

pub(super) struct Handoff(Phase);

impl Handoff {
    pub(super) fn prepare(ack: &Path) -> io::Result<Self> {
        let dir = ack.with_extension("handoff");
        std::fs::create_dir(&dir)?;
        Ok(Self(Phase::Waiting(dir)))
    }

    fn path(&self) -> &Path {
        match &self.0 {
            Phase::Waiting(path) | Phase::Allowed(path) => path,
        }
    }

    pub(super) fn command(&self, argv: &[std::ffi::OsString]) -> Command {
        let mut cmd = Command::new("/bin/bash");
        cmd.args(["-p", "-c", START, "fastgate-handoff"])
            .arg(self.path())
            .args(argv);
        cmd
    }

    pub(super) fn allow(&mut self) -> io::Result<()> {
        let Phase::Waiting(path) = &self.0 else {
            return Err(io::Error::other("launch was already authorized"));
        };
        std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(path.join("allow"))?;
        self.0 = Phase::Allowed(path.clone());
        Ok(())
    }

    pub(super) fn exec_failed(&self) -> io::Result<bool> {
        self.path().join("exec-failed").try_exists()
    }
}

impl Drop for Handoff {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.path());
    }
}

/// Do not keep the admission lock waiting on the OS to load an executable.
pub(super) fn spawn(mut cmd: Command) -> io::Result<Child> {
    let (send, recv) = std::sync::mpsc::sync_channel(0);
    std::thread::Builder::new()
        .name("fast-gate-spawn".into())
        .spawn(move || {
            if let Err(std::sync::mpsc::SendError(Ok(mut child))) = send.send(cmd.spawn()) {
                let _ = child.kill();
                let _ = child.wait();
            }
        })?;
    recv.recv_timeout(Duration::from_secs(3))
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "launch handoff deadline elapsed"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_revoked_pending_handoff_cannot_execute_late() {
        let dir = tempfile::tempdir().expect("temp");
        let ready = dir.path().join("ran");
        let args = ["touch".into(), ready.clone().into_os_string()];
        let ack = dir.path().join("test.ack");
        let gate = Handoff::prepare(&ack).expect("handoff");
        let mut pending = gate.command(&args);
        drop(gate);
        assert_eq!(pending.status().expect("gate runs").code(), Some(3));
        assert!(!ready.exists());
    }

    #[test]
    fn a_handoff_authorizes_once() {
        let dir = tempfile::tempdir().expect("temp");
        let mut gate = Handoff::prepare(&dir.path().join("test.ack")).expect("handoff");
        let mut pending = gate.command(&["true".into()]);
        gate.allow().expect("authorized");
        assert!(gate.allow().is_err());
        assert!(pending.status().expect("gate runs").success());
    }
}
