//! A serial owner can keep servers between groups. Only the observed
//! server command's own scope is exempt from borrower retirement.
use super::{Session, owned};
use crate::isolation::{group::tree, systemd::cgroup};
use fastgate_base::{process::Identity, sync::lock};
use std::{collections::BTreeMap, path::PathBuf, sync::Mutex};

struct Server {
    birth: u64,
    scope: PathBuf,
}

static SERVERS: Mutex<BTreeMap<u32, Server>> = Mutex::new(BTreeMap::new());

pub struct ServerScope(u32);

impl Session {
    pub fn retain_server(&self, id: &Identity) -> Option<ServerScope> {
        let root = self.capture_root()?;
        let scope = cgroup::of_process(id.pid).ok()?;
        if scope == root || !scope.starts_with(root) {
            return None;
        }
        let mut servers = lock(&SERVERS);
        let std::collections::btree_map::Entry::Vacant(slot) = servers.entry(id.pid) else {
            return None;
        };
        slot.insert(Server {
            birth: id.birth.number(),
            scope,
        });
        Some(ServerScope(id.pid))
    }
}

impl Drop for ServerScope {
    fn drop(&mut self) {
        lock(&SERVERS).remove(&self.0);
    }
}

/// None leaves the normal no-child check in charge. Some(false) means
/// an unrelated child or an unverified scope. Defer the global sweep
/// until the owner closes the servers, even on that error path.
pub(crate) fn only_servers() -> Option<bool> {
    let servers = lock(&SERVERS);
    if servers.is_empty() {
        return None;
    }
    let leaders = servers.keys().map(|&pid| pid as i32).collect();
    Some(settled(|| {
        owned::children() == leaders
            && tree::only_children(&leaders, |pid, birth| {
                let Ok(dir) = cgroup::of_process(pid) else {
                    return false;
                };
                belongs(&servers, pid, birth, &dir)
            })
            && owned::children() == leaders
    }))
}

fn belongs(servers: &BTreeMap<u32, Server>, pid: u32, birth: u64, dir: &std::path::Path) -> bool {
    if let Some(server) = servers.get(&pid) {
        return server.birth == birth && server.scope == dir;
    }
    servers
        .values()
        .any(|server| dir.starts_with(&server.scope))
}

#[test]
fn a_shared_server_cannot_exempt_another_tool_or_a_reused_pid() {
    let dir = std::path::Path::new("/captures/server.scope");
    let servers = BTreeMap::from([(
        7,
        Server {
            birth: 10,
            scope: dir.into(),
        },
    )]);
    assert!(belongs(&servers, 7, 10, dir));
    assert!(belongs(&servers, 8, 12, &dir.join("child")));
    assert!(!belongs(&servers, 7, 12, dir));
    assert!(!belongs(
        &servers,
        9,
        12,
        &dir.with_file_name("borrower.scope")
    ));
}

fn settled(mut check: impl FnMut() -> bool) -> bool {
    // The reaper may have consumed an adopted helper between the
    // process table and cgroup reads. Recheck the same pinned leaders.
    crate::isolation::group::reaper::drained(|| Ok(check())).unwrap_or(false)
}

#[test]
fn a_disappearing_adopted_helper_requires_a_fresh_census() {
    let mut pending = true;
    assert!(settled(|| !std::mem::take(&mut pending)));
    assert!(!settled(|| false));
}
