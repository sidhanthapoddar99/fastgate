//! The kill-on-close of a fake unit that imitates a backend whose kernel ends a tree when its
//! owner dies. A keeper process waits on a pipe whose other end only the owner holds; when the
//! owner closes it, or dies, the keeper kills the unit's members until none is left: every process
//! tagged for the unit, every process its ledger names by ID and start, and every descendant of
//! one, found in one pass before any is killed, so a process that cleared its environment is not
//! lost when its parent dies first.

use super::scan::TAG;
use std::io;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};

/// Waits for the owner's end, then kills the unit's members, looking again until a look finds
/// none, at most 200 times 50 ms. `$1` is the tag variable, `$2` the unit's number and `$3` its
/// ledger. A look reads every process's `stat` through one `cat`, not one process per file: with
/// a thousand processes on a busy machine, a process per file made one look take longer than a
/// test waits for the kernel's kill.
const SCRIPT: &str = r#"read -r _ || :
seeds() {
  grep -l -z -e "^$1=.*/$2\(/.*\)\?\$" /proc/[0-9]*/environ 2>/dev/null |
    sed -n 's#^/proc/\([0-9]*\)/environ$#\1#p'
  [ -f "$3" ] && while read -r p s; do
    t=$(sed 's/.*) //' "/proc/$p/stat" 2>/dev/null | cut -d' ' -f20)
    [ "$t" = "$s" ] && echo "$p"
  done < "$3"
}
members() {
  s=$(seeds "$@" | tr '\n' ' ')
  cat /proc/[0-9]*/stat 2>/dev/null |
    sed -n 's/^\([0-9]*\) .*) [^Z] \([0-9]*\) .*/\1 \2/p' | awk -v seeds="$s" '
    BEGIN { n = split(seeds, list, " "); for (i = 1; i <= n; i++) in_unit[list[i]] = 1 }
    { parent[$1] = $2 }
    END {
      changed = 1
      while (changed) {
        changed = 0
        for (p in parent) if (!(p in in_unit) && (parent[p] in in_unit)) { in_unit[p] = 1; changed = 1 }
      }
      for (p in in_unit) if (p in parent) print p
    }'
}
n=0
while [ "$n" -lt 200 ]; do
  found=$(members "$@")
  [ -z "$found" ] && exit 0
  kill -KILL $found 2>/dev/null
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
    pub(super) fn start(id: u64, ledger: &Path) -> io::Result<Self> {
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", SCRIPT, "fastgate-fake-keeper", TAG, &id.to_string()])
            .arg(ledger)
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
