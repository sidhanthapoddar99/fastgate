//! Who a process runs as, and what it may reach by that.

use serde::{Deserialize, Serialize};
use std::process::{Command, Stdio};
use std::time::Duration;

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Who {
    /// The user, the groups, and the kernel's own views of users, networks and processes.
    rights: String,
    umask: String,
}

impl Who {
    pub(super) fn now() -> Self {
        let (rights, umask) = match std::fs::read_to_string("/proc/self/status") {
            Ok(status) => of_status(&status),
            Err(_) => asked(),
        };
        let views = ["user", "net", "pid", "pid_for_children"];
        let views = views.map(|view| std::fs::read_link(format!("/proc/self/ns/{view}")).ok());
        Self {
            rights: format!("{rights} {views:?}"),
            umask,
        }
    }

    pub(super) fn may_the_same_as(&self, other: &Self) -> bool {
        self.rights == other.rights
    }

    /// Its umask, when it is another one than that of `outside`.
    pub(super) fn own_umask(self, outside: &Self) -> Option<String> {
        (self.umask != outside.umask).then_some(self.umask)
    }
}

/// The user with the groups, and the umask, from the kernel's text about a process.
fn of_status(status: &str) -> (String, String) {
    let line = |name: &str| {
        let lines = status.lines();
        let mut of = lines.filter_map(|line| line.strip_prefix(name)?.strip_prefix(':'));
        of.next().unwrap_or_default().trim().to_owned()
    };
    let rights = ["Uid", "Gid", "Groups"].map(line).join(", ");
    (rights, line("Umask"))
}

/// The same from a shell, where the kernel has no such text. A process can read its own umask only
/// by setting another one, which would hit the files that its other threads make. Windows has
/// neither, and nothing to compare.
fn asked() -> (String, String) {
    let mut shell = Command::new("/bin/sh");
    shell.args(["-c", "umask && PATH=/usr/bin:/bin id"]);
    shell.stdin(Stdio::null()).stderr(Stdio::null());
    let ask = || fastgate_base::launch::bounded(&mut shell, 64 << 10, Duration::from_secs(5));
    let said = fastgate_base::started::asking(ask);
    let said = said.map_or_else(|_| Vec::new(), |(_, said)| said);
    let said = String::from_utf8_lossy(&said);
    let (umask, id) = said.split_once('\n').unwrap_or_default();
    (id.trim().to_owned(), umask.to_owned())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn another_user_group_or_umask_is_told_apart() {
        let status = |uid: &str, groups: &str| {
            format!("Name:\tx\nUmask:\t0022\nUid:\t{uid}\nGid:\t1\t1\t1\t1\nGroups:\t{groups}\n")
        };
        let one = of_status(&status("1\t1\t1\t1", "4 24"));
        assert_eq!(one.1, "0022");
        assert_ne!(one.0, of_status(&status("0\t0\t0\t0", "4 24")).0);
        assert_ne!(one.0, of_status(&status("1\t1\t1\t1", "4")).0);
        let who = |umask: &str| Who {
            rights: one.0.clone(),
            umask: umask.to_owned(),
        };
        assert!(who("0022").may_the_same_as(&who("0077")));
        assert_eq!(who("0077").own_umask(&who("0022")).as_deref(), Some("0077"));
        assert_eq!(who("0022").own_umask(&who("0022")), None);
    }

    /// A shell names the user and the umask that this process has.
    #[test]
    fn a_shell_knows_the_user_and_the_umask() {
        let (id, umask) = asked();
        let own = tempfile::tempfile().unwrap().metadata().unwrap();
        let uid = std::os::unix::fs::MetadataExt::uid(&own);
        assert!(id.contains(&format!("uid={uid}")), "{id}");
        let octal = u32::from_str_radix(&umask, 8);
        assert!(octal.is_ok_and(|mask| mask <= 0o777), "{umask}");
    }
}
