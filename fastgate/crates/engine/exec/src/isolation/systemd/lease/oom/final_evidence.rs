//! Judge final memory counters and the retained scope result against one manager reply.

use crate::isolation::systemd::scope_kills::ScopeKills;

use super::{
    CapBaseline, CapEvents, FailedScope, HeldUnit, Slice, SliceMemory, SliceOwnership,
    judge_scope_kill, local_cap_events, not_this_scope, or_counted, properties, scope_identity,
    scope_record_from,
};

const FIELDS: &[&str] = &[
    "LoadState",
    "ActiveState",
    "Result",
    "ControlGroup",
    "ControlGroupId",
    "InvocationID",
];

pub struct FinalEvidence {
    pub memory: Result<SliceMemory, String>,
    pub scope_kill: Result<bool, String>,
    pub failed_scope: Option<FailedScope>,
}

impl HeldUnit {
    pub fn final_evidence(
        &self,
        slice: &Slice,
        owner: &SliceOwnership,
        scope: &Self,
        [slice_before, scope_before]: [Option<CapBaseline>; 2],
    ) -> FinalEvidence {
        let memory = slice.final_memory(owner, &self.fd, slice_before);
        scope.finish_scope(memory, scope_before, properties)
    }

    fn finish_scope(
        &self,
        memory: Result<SliceMemory, String>,
        baseline: Option<CapBaseline>,
        query: impl FnOnce(&str, &[&str]) -> Result<String, String>,
    ) -> FinalEvidence {
        let Some((unit, invocation)) = &self.scope else {
            let (scope_kill, failed_scope) = self.kill_evidence();
            return FinalEvidence {
                memory: memory.and(Err("no pinned launcher scope".into())),
                scope_kill,
                failed_scope,
            };
        };
        let events = local_cap_events(&self.fd, &self.dir, baseline);
        // The launcher reads its own scope, which cannot be collected while it lives. Its count
        // stands in for the failed result that `OOMPolicy=continue` no longer leaves, and so does
        // what the scope's watch acts on: a kill counted in a cgroup a tool made inside the scope,
        // or a systemd-oomd mark.
        let own_kill = matches!(&events, Ok(events) if events.kills > 0);
        let below = self.kills.as_ref().map_or(Ok(false), ScopeKills::killed);
        let sampled = memory.and_then(|memory| events.map(|events| (memory, events)));
        // Read the manager after the counters. A failed sample still needs its own OOM verdict.
        let shown = query(unit, FIELDS);
        let memory = sampled.and_then(|(memory, events)| {
            let shown = shown.as_deref().map_err(Clone::clone)?;
            self.bind_sample(unit, invocation, shown, memory, events)
        });
        let (scope_kill, failed_scope) = self.with_oomd_marks(match shown {
            Ok(shown) => {
                let (record, failed) = scope_record_from(invocation, &shown);
                let judged = judge_scope_kill(unit, record);
                // A failed sample is already the memory verdict's error, so it adds none here.
                let counted = || if own_kill { Ok(true) } else { below };
                (or_counted(judged, counted), failed)
            }
            Err(why) => (Err(why), None),
        });
        FinalEvidence {
            memory,
            scope_kill,
            failed_scope,
        }
    }

    fn bind_sample(
        &self,
        unit: &str,
        invocation: &str,
        shown: &str,
        mut memory: SliceMemory,
        events: CapEvents,
    ) -> Result<SliceMemory, String> {
        let current = scope_identity(unit, &self.dir, &self.fd, shown)?;
        if current.as_deref() != Some(invocation) {
            return Err(not_this_scope(unit));
        }
        memory.cap_at_peak = memory.cap_at_peak.or(events.cap_at_peak);
        memory.kills = memory.kills.saturating_add(events.kills);
        memory.max = memory.max.saturating_add(events.max);
        memory.local_oom = memory.local_oom.saturating_add(events.oom);
        Ok(memory)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::fs;
    use std::path::Path;
    use std::sync::Arc;

    const UNIT: &str = "fixture.scope";
    const INVOCATION: &str = "0123456789abcdef0123456789abcdef";

    fn scope(dir: &Path) -> HeldUnit {
        HeldUnit {
            dir: crate::isolation::systemd::cgroup::dir(UNIT),
            fd: Arc::new(fs::File::open(dir).expect("pin scope fixture").into()),
            scope: Some((UNIT.into(), INVOCATION.into())),
            kills: None,
        }
    }

    fn reply(scope: &HeldUnit, invocation: &str) -> String {
        let id = rustix::fs::fstat(scope.fd.as_ref())
            .expect("pinned identity")
            .st_ino;
        format!(
            "LoadState=loaded\nActiveState=failed\nResult=oom-kill\nControlGroup=/{UNIT}\nControlGroupId={id}\nInvocationID={invocation}\n"
        )
    }

    #[test]
    fn one_scope_reply_binds_the_final_sample_and_result() {
        let dir = tempfile::tempdir().expect("fixture");
        let scope = scope(dir.path());
        let counter = dir.path().join("memory.events.local");
        fs::write(&counter, "max 2\noom 1\noom_kill 1\n").expect("scope counters");
        let memory = SliceMemory {
            owner: SliceOwnership::Unverified,
            kills: 0,
            local_oom: 0,
            local_max: 3,
            max: 3,
            cpu_usec: None,
            kernel_memory_peak: Some(1024),
            cap_at_peak: None,
        };
        let evidence = scope.finish_scope(Ok(memory.clone()), None, |unit, fields| {
            assert_eq!(unit, UNIT);
            assert!(fields.contains(&"ControlGroupId"));
            assert!(fields.contains(&"Result"));
            fs::write(&counter, "max 4\noom 2\noom_kill 1\n").expect("later counters");
            Ok(reply(&scope, INVOCATION))
        });
        let combined = evidence.memory.expect("both counter samples were verified");
        assert_eq!(combined.kernel_memory_peak, Some(1024));
        assert_eq!(
            (combined.max, combined.local_oom, combined.kills),
            (5, 1, 1)
        );
        assert_eq!(evidence.scope_kill, Ok(true));
        assert!(evidence.failed_scope.is_some());

        let replaced = scope.finish_scope(Ok(memory), None, |_, _| {
            Ok(reply(&scope, "11111111111111111111111111111111"))
        });
        assert!(replaced.memory.is_err());
        assert!(replaced.scope_kill.is_err());
        assert!(replaced.failed_scope.is_none());
    }

    #[test]
    fn a_live_scopes_own_kill_count_stands_in_for_a_failed_result() {
        let dir = tempfile::tempdir().expect("fixture");
        let scope = scope(dir.path());
        let id = rustix::fs::fstat(scope.fd.as_ref())
            .expect("pinned identity")
            .st_ino;
        let running = format!(
            "LoadState=loaded\nActiveState=active\nResult=success\nControlGroup=/{UNIT}\nControlGroupId={id}\nInvocationID={INVOCATION}\n"
        );
        let counter = dir.path().join("memory.events.local");
        for (kills, killed) in [(0, false), (1, true)] {
            fs::write(&counter, format!("max 1\noom 1\noom_kill {kills}\n")).expect("counters");
            let memory = SliceMemory {
                owner: SliceOwnership::Unverified,
                kills: 0,
                local_oom: 0,
                local_max: 0,
                max: 0,
                cpu_usec: None,
                kernel_memory_peak: None,
                cap_at_peak: None,
            };
            let evidence = scope.finish_scope(Ok(memory), None, |_, _| Ok(running.clone()));
            assert_eq!(evidence.scope_kill, Ok(killed));
            assert_eq!(evidence.memory.expect("bound sample").kills, kills);
            assert!(evidence.failed_scope.is_none());
        }
    }

    /// A tool can make its own cgroup inside the launcher's scope. A kill there leaves the scope's
    /// local count at 0, and a systemd-oomd kill leaves no count at all, but the scope's watch acts
    /// on both, so the final evidence counts them too.
    #[test]
    fn a_live_scopes_kill_below_it_or_oomd_mark_stands_in_for_a_failed_result() {
        use rustix::fs::{XattrFlags, setxattr};
        for mark in [false, true] {
            let dir = tempfile::tempdir_in("/dev/shm").expect("fixture with user xattrs");
            fs::write(
                dir.path().join("memory.events.local"),
                "max 0\noom 0\noom_kill 0\n",
            )
            .expect("local counters");
            let events = dir.path().join("memory.events");
            fs::write(&events, "oom_kill 0\n").expect("counters");
            let mut scope = scope(dir.path());
            scope.kills = Some(ScopeKills::pinned(dir.path(), false).expect("baseline"));
            if mark {
                setxattr(dir.path(), "user.oomd_kill", b"1", XattrFlags::empty()).expect("mark");
            } else {
                fs::write(&events, "oom_kill 1\n").expect("a kill below the scope");
            }
            let id = rustix::fs::fstat(scope.fd.as_ref())
                .expect("identity")
                .st_ino;
            let running = format!(
                "LoadState=loaded\nActiveState=active\nResult=success\nControlGroup=/{UNIT}\nControlGroupId={id}\nInvocationID={INVOCATION}\n"
            );
            let memory = SliceMemory {
                owner: SliceOwnership::Unverified,
                kills: 0,
                local_oom: 0,
                local_max: 0,
                max: 0,
                cpu_usec: None,
                kernel_memory_peak: None,
                cap_at_peak: None,
            };
            let evidence = scope.finish_scope(Ok(memory), None, |_, _| Ok(running.clone()));
            assert_eq!(evidence.scope_kill, Ok(true), "marked: {mark}");
        }
    }

    #[test]
    fn a_failed_sample_still_judges_the_original_scopes_oom_result() {
        let dir = tempfile::tempdir().expect("fixture");
        let scope = scope(dir.path());
        let evidence = scope.finish_scope(Err("no slice counters".into()), None, |_, _| {
            Ok(reply(&scope, INVOCATION))
        });
        assert_eq!(evidence.memory, Err("no slice counters".into()));
        assert_eq!(evidence.scope_kill, Ok(true));
        assert!(evidence.failed_scope.is_some());
    }
}
