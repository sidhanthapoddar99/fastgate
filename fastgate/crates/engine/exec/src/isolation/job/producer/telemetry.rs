//! MSVC's linker can leave its telemetry uploader running. Keep a handle to a
//! linker seen under a live Job leader so even its *exited* PID cannot be reused.
//! A missed observation gives no exemption. Never kill by PID or forgive a Job kill.

use super::census::{Pending, may_wait, telemetry_only};
use crate::isolation::job::os::{ENDED, Job};
use fastgate_base::process::windows_processes;
use fastgate_base::sync::lock;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use winsafe::{HPROCESS, co, guard::CloseHandleGuard};

type Handle = CloseHandleGuard<HPROCESS>;
type Row = (u32, u32, String);

struct Linker {
    pid: u32,
    handle: Handle,
    path: PathBuf,
}

pub(crate) struct Watch {
    job: Weak<Job>,
    links: Mutex<Vec<Linker>>,
    note: Mutex<Option<String>>,
}

impl Watch {
    pub(crate) fn new(job: &Arc<Job>) -> Arc<Self> {
        Arc::new(Self {
            job: Arc::downgrade(job),
            links: Mutex::default(),
            note: Mutex::default(),
        })
    }

    pub(crate) fn take_note(&self) -> Option<String> {
        lock(&self.note).take()
    }

    /// The leader's existing waiter reads a process snapshot only on a new
    /// Job start. A large Job can overflow the binding's fixed PID list, so
    /// follow live parents up to the suspended-at-launch leader we placed.
    pub(crate) fn until_exit(&self, leader: u32) {
        let Some(process) = open(leader, false) else {
            return;
        };
        let mut last = 0;
        while let Ok(co::WAIT::TIMEOUT) = process.WaitForSingleObject(Some(5)) {
            let Some(job) = self.job.upgrade() else {
                return;
            };
            let Ok(counts) = job.accounting() else {
                return;
            };
            if counts.total_processes != last && counts.active_processes > 1 {
                last = counts.total_processes;
                if let Ok(rows) = windows_processes() {
                    self.observe(leader, &rows);
                }
            }
        }
    }

    fn observe(&self, leader: u32, rows: &[Row]) {
        let mut links = lock(&self.links);
        for (pid, _, name) in rows {
            if !name.eq_ignore_ascii_case("link.exe") || links.iter().any(|p| p.pid == *pid) {
                continue;
            }
            if let Some(linker) = linker(*pid, leader, rows) {
                if links.len() == 16 {
                    // A long build can link many crates after starting one
                    // uploader. Keep its parent while the child is still here.
                    let Some(index) = links.iter().position(|link| {
                        !rows.iter().any(|(_, parent, name)| {
                            *parent == link.pid && name.eq_ignore_ascii_case("vctip.exe")
                        })
                    }) else {
                        continue;
                    };
                    links.remove(index);
                }
                links.push(linker);
            }
        }
    }

    /// Keep the observed linker handles for this retirement only. Other
    /// helpers can exit after Cargo does, leaving the uploader alone.
    pub(crate) fn retirement(&self) -> impl FnMut() -> Option<Pending> + '_ {
        let links = std::mem::take(&mut *lock(&self.links));
        move || self.finish(&links)
    }

    /// End only a fully proved linker child. A missing linker handle can
    /// authorize a wait for natural exit, never a termination or a pass.
    fn finish(&self, links: &[Linker]) -> Option<Pending> {
        let job = self.job.upgrade()?;
        if job.active().ok()? != 1 {
            return None;
        }
        let ids = job.members().ok()?;
        let [pid] = ids.as_slice() else { return None };
        let child = open(*pid, true)?;
        let path = image(&child)?;
        let name = path.file_name()?.to_str()?;
        let rows = windows_processes().ok()?;
        let (_, parent, _) = rows.iter().find(|r| r.0 == *pid)?;
        let link = links.iter().find(|link| link.pid == *parent);
        if may_wait(name, installed(&path), link.is_some()) {
            if !path.with_file_name("link.exe").is_file()
                || rows
                    .iter()
                    .any(|(id, _, exe)| id == parent && !exe.eq_ignore_ascii_case("link.exe"))
            {
                return None;
            }
            return pending(&job, child, *pid);
        }
        let link = link?;
        let source = link.path.file_name()?.to_str()?;
        if link.handle.WaitForSingleObject(Some(0)).ok()? != co::WAIT::OBJECT_0 {
            return None;
        }
        let (born, exited, _, _) = link.handle.GetProcessTimes().ok()?;
        let created = u64::from(child.GetProcessTimes().ok()?.0);
        if !telemetry_only(job.active().ok()?, name, Some(source))
            || path.parent() != link.path.parent()
            || link.handle.GetExitCodeProcess().ok()? != 0
            || !(u64::from(born)..=u64::from(exited)).contains(&created)
            || job.members().ok()? != ids
            || job.active().ok()? != 1
        {
            return None;
        }
        child.TerminateProcess(ENDED).ok()?;
        *lock(&self.note) = Some(format!(
            "fastgate: ended MSVC telemetry vctip.exe (PID {pid}, parent link.exe PID {parent})"
        ));
        None
    }

    /// Diagnostic only. Never treat a missing name or parent as evidence.
    pub(crate) fn leftovers(job: &Job) -> Option<String> {
        let ids = job.members().ok()?;
        let rows = windows_processes().ok()?;
        let names: Vec<_> = rows
            .iter()
            .filter(|r| ids.contains(&r.0))
            .map(|(pid, parent, name)| {
                format!("{} (PID {pid}, parent PID {parent})", name.escape_debug())
            })
            .collect();
        (!names.is_empty()).then(|| format!("the Job still held {}", names.join(", ")))
    }
}

/// The pinned handle rules out PID reuse. A new member, even one that
/// exited between polls, or an unreadable observation ends extra time.
fn pending(job: &Arc<Job>, child: Handle, pid: u32) -> Option<Pending> {
    let original = job.accounting().ok()?;
    if original.active_processes != 1 || job.members().ok()?.as_slice() != [pid] {
        return None;
    }
    let job = Arc::downgrade(job);
    Some(Box::new(move || {
        job.upgrade()
            .and_then(|job| job.accounting().ok())
            .is_some_and(|now| {
                now.active_processes == 1 && now.total_processes == original.total_processes
            })
            && child.WaitForSingleObject(Some(0)).ok() == Some(co::WAIT::TIMEOUT)
    }))
}

fn open(pid: u32, terminate: bool) -> Option<Handle> {
    let mut flags = co::PROCESS::QUERY_LIMITED_INFORMATION | co::PROCESS::SYNCHRONIZE;
    if terminate {
        flags |= co::PROCESS::TERMINATE;
    }
    HPROCESS::OpenProcess(flags, false, pid).ok()
}

fn image(process: &HPROCESS) -> Option<PathBuf> {
    Some(PathBuf::from(
        process
            .QueryFullProcessImageName(co::PROCESS_NAME::WIN32)
            .ok()?,
    ))
}

/// Require the installed tool pair. Project-local lookalikes get no exemption.
fn installed(path: &Path) -> bool {
    let Some(path) = path.to_str() else {
        return false;
    };
    let path = path.to_ascii_lowercase();
    ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"]
        .into_iter()
        .filter_map(std::env::var_os)
        .any(|root| {
            path.starts_with(&format!(
                "{}\\microsoft visual studio\\",
                root.to_string_lossy().to_ascii_lowercase()
            ))
        })
        && path.contains("\\vc\\tools\\msvc\\")
        && path.contains("\\bin\\host")
}

fn linker(pid: u32, leader: u32, rows: &[Row]) -> Option<Linker> {
    let handle = open(pid, false)?;
    let path = image(&handle)?;
    if !installed(&path) || !path.file_name()?.eq_ignore_ascii_case("link.exe") {
        return None;
    }
    if pid == leader {
        return Some(Linker { pid, handle, path });
    }
    let mut current = pid;
    let mut created = u64::from(handle.GetProcessTimes().ok()?.0);
    for _ in 0..32 {
        let parent = rows.iter().find(|row| row.0 == current)?.1;
        let above = open(parent, false)?;
        let birth = u64::from(above.GetProcessTimes().ok()?.0);
        if birth > created {
            return None;
        }
        if parent == leader {
            return Some(Linker { pid, handle, path });
        }
        current = parent;
        created = birth;
    }
    None
}
