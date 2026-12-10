//! Finding a fake unit's processes. Every process a fake unit starts carries the unit's path in a
//! variable, and so does everything it starts, a process that leaves its group or session
//! included, so a scan of `/proc` finds them the way a kernel's own tracking would.

use std::collections::BTreeMap;
use std::io;

/// The variable that names the units a process belongs to: each unit's number, outermost first,
/// as `/<lease>/<target>`.
pub const TAG: &str = "FG_TEST_ISOLATION_UNIT";

/// One live process of a fake unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Member {
    pub started: u64,
    pub group: i32,
    pub session: i32,
}

/// The live processes, zombies left out, whose tag names unit `id`.
pub fn members(id: u64) -> Result<BTreeMap<u32, Member>, String> {
    let mut out = BTreeMap::new();
    let entries = std::fs::read_dir("/proc").map_err(|e| format!("/proc: {e}"))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("/proc: {e}"))?;
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        if let Some(member) = member(pid, id)? {
            out.insert(pid, member);
        }
    }
    Ok(out)
}

/// Process `pid` as a member of unit `id`, or `None` when it is gone, a zombie, another user's,
/// or not tagged for that unit.
pub fn member(pid: u32, id: u64) -> Result<Option<Member>, String> {
    let Some(tag) = read(pid, "environ")?.and_then(|environ| tag_of(&environ)) else {
        return Ok(None);
    };
    if !names(&tag, id) {
        return Ok(None);
    }
    let Some(stat) = read(pid, "stat")? else {
        return Ok(None);
    };
    let text = String::from_utf8_lossy(&stat);
    let fields = fastgate_base::proc::Stat::parse(&text)
        .ok_or_else(|| format!("/proc/{pid}/stat is malformed"))?;
    if matches!(fields.state(), Some("Z" | "X")) {
        return Ok(None);
    }
    let parsed = (|| {
        Some(Member {
            started: fields.start_time()?,
            group: fields.group()?,
            session: fields.session()?,
        })
    })();
    parsed
        .map(Some)
        .ok_or_else(|| format!("/proc/{pid}/stat is malformed"))
}

/// Whether a tag such as `/3/7` names unit `id`, itself or one it nests in.
pub fn names(tag: &str, id: u64) -> bool {
    let id = id.to_string();
    tag.split('/').skip(1).any(|part| part == id)
}

fn tag_of(environ: &[u8]) -> Option<String> {
    let prefix = format!("{TAG}=");
    environ
        .split(|b| *b == 0)
        .find_map(|entry| entry.strip_prefix(prefix.as_bytes()))
        .map(|value| String::from_utf8_lossy(value).into_owned())
}

fn read(pid: u32, file: &str) -> Result<Option<Vec<u8>>, String> {
    match std::fs::read(format!("/proc/{pid}/{file}")) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e)
            if fastgate_base::proc::vanished(&e) || e.kind() == io::ErrorKind::PermissionDenied =>
        {
            Ok(None)
        }
        Err(e) => Err(format!("/proc/{pid}/{file}: {e}")),
    }
}
