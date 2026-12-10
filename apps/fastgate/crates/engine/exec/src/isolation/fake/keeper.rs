//! The kill-on-close of a fake unit that imitates a backend whose kernel ends a tree when its
//! owner dies. A keeper process waits on a pipe whose other end only the owner holds; when the
//! owner closes it, or dies, the keeper kills every process tagged for the unit until none is
//! left.

use super::scan::TAG;
use std::io;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};

/// Waits for the owner's end, then kills the unit's processes, looking again until a look finds
/// none, at most 200 times 50 ms.
const SCRIPT: &str = r#"read -r _ || :
n=0
while [ "$n" -lt 200 ]; do
  found=
  for f in $(grep -l -z -e "^$1=.*/$2\(/.*\)\?\$" /proc/[0-9]*/environ 2>/dev/null); do
    p=${f#/proc/}; p=${p%/environ}
    kill -KILL "$p" 2>/dev/null && found=1
  done
  [ -z "$found" ] && exit 0
  sleep 0.05
  n=$((n + 1))
done
exit 1
"#;

/// The owner's end of a keeper's pipe, shared so a fault can cut it as an owner's death would.
pub(super) type OwnerEnd = Arc<Mutex<Option<ChildStdin>>>;

pub(super) struct Keeper {
    child: Child,
    owner: OwnerEnd,
}

impl Keeper {
    pub(super) fn start(id: u64) -> io::Result<Self> {
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", SCRIPT, "fastgate-fake-keeper", TAG, &id.to_string()])
            .env_remove(TAG)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = fastgate_base::reaper::spawn(&mut command)?;
        let owner = Arc::new(Mutex::new(child.stdin.take()));
        Ok(Self { child, owner })
    }

    pub(super) fn owner(&self) -> OwnerEnd {
        Arc::clone(&self.owner)
    }
}

/// Closes the owner's end, as the owner's death would.
pub(super) fn cut(owner: &OwnerEnd) {
    owner
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
}

impl Drop for Keeper {
    fn drop(&mut self) {
        cut(&self.owner);
        let _ = self.child.wait();
    }
}
