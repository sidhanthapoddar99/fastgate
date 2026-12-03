//! Recognises the Linux Go startup probe before the launch projection removes its CPU questions.

use super::{Act, EventKind, Kernel, Question, QuestionLog, target};
use std::collections::BTreeMap;
use std::path::Path;

const PAGE_SIZE: &str = "/sys/kernel/mm/transparent_hugepage/hpage_pmd_size";
const MEMBERSHIP: &str = "/proc/self/cgroup";
const MOUNTS: &str = "/proc/self/mountinfo";

enum Event<'a> {
    Exec(u32, u64),
    Open(&'a Question),
    Boundary(u32),
}

#[derive(Clone, Copy)]
enum Startup {
    PageSize(u64),
    Membership(u64),
    Mounts(u64),
    Cpu { exec: u64, mounts: u64 },
}

pub(super) fn probes(log: &QuestionLog, scope: &Path) -> Vec<(u64, u64)> {
    let mut events: Vec<_> = log
        .questions
        .iter()
        .chain(&log.outputs)
        .filter_map(|q| {
            let event = match q.act {
                Act::Exec if q.outcome.is_ok() => Event::Exec(q.pid, q.order),
                Act::Open => Event::Open(q),
                _ => return None,
            };
            Some((q.order, event))
        })
        .chain(log.launch_events.iter().filter_map(|event| {
            (event.kind == EventKind::StartupBoundary)
                .then_some((event.order, Event::Boundary(event.pid)))
        }))
        .collect();
    events.sort_by_key(|(order, _)| *order);
    recognise(events, &scope.join("cpu.max"))
}

fn recognise(events: Vec<(u64, Event<'_>)>, max: &Path) -> Vec<(u64, u64)> {
    let mut starts = BTreeMap::new();
    let mut found = Vec::new();
    for (_, event) in events {
        match event {
            Event::Exec(pid, order) => {
                starts.insert(pid, Startup::PageSize(order));
            }
            Event::Boundary(pid) => {
                starts.remove(&pid);
            }
            Event::Open(q) => {
                if let Some(startup) = starts.remove(&q.pid)
                    && let Some(next) = startup.open(q, max, &mut found)
                {
                    starts.insert(q.pid, next);
                }
            }
        }
    }
    found
}

impl Startup {
    fn open(self, q: &Question, max: &Path, found: &mut Vec<(u64, u64)>) -> Option<Self> {
        let path = target(q);
        if q.call != "openat" || !path.is_absolute() || q.path != path {
            return None;
        }
        match self {
            // Go's allocator asks for the transparent hugepage size first. The host answer
            // remains in the shape. Only this exact first open can precede the CPU probe.
            Self::PageSize(exec) if path == Path::new(PAGE_SIZE) && q.flags == "O_RDONLY" => {
                data_open(q, &path, true).then_some(Self::Membership(exec))
            }
            _ if q.flags != "O_RDONLY|O_CLOEXEC" => None,
            Self::Membership(exec) if path == Path::new(MEMBERSHIP) => {
                data_open(q, &path, false).then_some(Self::Mounts(exec))
            }
            Self::Mounts(exec) if path == Path::new(MOUNTS) => data_open(q, &path, false)
                .then_some(Self::Cpu {
                    exec,
                    mounts: q.order,
                }),
            Self::Cpu { exec, mounts } if path == max && data_open(q, &path, true) => {
                found.push((exec, mounts));
                None
            }
            _ => None,
        }
    }
}

fn data_open(q: &Question, path: &Path, allow_missing: bool) -> bool {
    if q.outcome.is_ok() {
        matches!(&q.kernel, Some(Kernel::Path(resolved)) if resolved == path)
    } else {
        allow_missing && q.outcome.errno() == Some("ENOENT")
    }
}
