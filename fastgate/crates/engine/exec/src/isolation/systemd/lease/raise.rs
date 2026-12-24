//! A higher memory limit for a live slice.

use super::{MemoryHigh, Slice};
use crate::isolation::systemd::bus::{CallError, Sent, Unheard, set_properties};
use std::time::{Duration, Instant};

/// The question for a higher limit that systemd has not answered yet, with that limit. A run holds
/// one at most, and letting it go closes its connection.
#[derive(Debug, Default)]
pub struct Raising(Option<(u64, Sent)>);

impl Slice {
    /// Raises the hard memory limit of the live slice, and of the launcher's scope in it, to `bytes`,
    /// and the line of a gate's slice with it, and says whether the kernel gives them that by
    /// `deadline`. After `false` they may still go up later. An error says that systemd was never
    /// asked, so they stay as they are. The manager is told, not the cgroup alone, because it writes
    /// its own number again at its next reload.
    ///
    /// A question that systemd leaves without an answer stays `open`, and the next call for the same
    /// limit goes on waiting for it. Only a refusal, a closed bus or another limit asks anew.
    pub fn raise_memory(
        &self,
        bytes: u64,
        open: &mut Raising,
        deadline: Instant,
    ) -> Result<bool, String> {
        let same = open.0.take().filter(|(limit, _)| *limit == bytes);
        let heard = match same.map(|(_, sent)| sent.accepted(deadline)) {
            None | Some(Err(Unheard::Failed)) => self.ask_for(bytes, deadline)?,
            Some(heard) => heard,
        };
        match heard {
            Ok(()) => Ok(crate::isolation::poll::wait_until(
                deadline,
                Duration::from_millis(1),
                || self.allows(bytes),
            )),
            Err(Unheard::Late(sent)) => {
                open.0 = Some((bytes, sent));
                Ok(false)
            }
            Err(Unheard::Failed) => Ok(false),
        }
    }

    /// Asks for the limit and waits for the answer. An error says that nothing was asked.
    fn ask_for(&self, bytes: u64, deadline: Instant) -> Result<Result<(), Unheard>, String> {
        let units = [&self.name, &self.scope];
        let mut limits = units.map(|unit| (unit.as_str(), vec![("MemoryMax", bytes.into())]));
        if MemoryHigh::of(&self.dir)? == MemoryHigh::Gate {
            let line = MemoryHigh::Gate.property(bytes);
            limits[0].1.push(("MemoryHigh", line.into()));
        }
        match set_properties(limits, deadline) {
            Ok(sent) => Ok(sent.accepted(deadline)),
            Err(CallError::Unsent(why)) => Err(format!("systemd could not be asked: {why}")),
            Err(_) => Ok(Err(Unheard::Failed)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::{bind_live, start_payload};
    use super::*;
    use crate::isolation::systemd::cgroup::manager;
    use fastgate_fake_systemd::{Answer, FakeSystemd, Rule};
    use std::sync::atomic::{AtomicU32, Ordering};

    const CHILD: &str = "FG_TEST_LATE_RAISE";
    const MIB: u64 = 1 << 20;

    /// Raises the limit of a live slice in this order: twice to one that systemd does not answer, to
    /// another one, and then twice to one that it refuses once.
    fn raises() {
        let run = fastgate_base::RunId::new("late-raise").expect("run ID");
        let slice = Slice::for_run(&run);
        let owner = slice.create("raised", 256 * MIB, 100).expect("a slice");
        let owner = bind_live(&slice, &owner);
        let mut payload = start_payload(&slice);
        let mut open = Raising::default();
        let mut raise = |mib: u64, within_ms: u64| {
            let end = Instant::now() + Duration::from_millis(within_ms);
            let up = slice.raise_memory(mib * MIB, &mut open, end);
            (up, open.0.as_ref().map(|(limit, _)| limit / MIB))
        };
        let seen = [
            raise(512, 300),
            raise(512, 300),
            raise(768, 20_000),
            raise(1024, 20_000),
            raise(1024, 20_000),
        ];
        slice.stop_owned(&owner, false).expect("retire the slice");
        let _ = payload.wait();
        let expected = [
            (Ok(false), Some(512)),
            (Ok(false), Some(512)),
            (Ok(true), None),
            (Ok(false), None),
            (Ok(true), None),
        ];
        assert_eq!(seen, expected);
    }

    #[test]
    fn a_question_stays_open_for_its_own_limit_alone() {
        if std::env::var_os(CHILD).is_some() {
            return raises();
        }
        if !manager::available() {
            return;
        }
        // Each limit is asked for the slice and for its scope. systemd never answers the first
        // question and refuses the third.
        let nth = |calls: std::ops::Range<u32>| {
            let asked = AtomicU32::new(0);
            let member = Rule::on("SetUnitProperties");
            member.and(move |_| calls.contains(&asked.fetch_add(1, Ordering::Relaxed)))
        };
        let refused = Answer::error("org.freedesktop.DBus.Error.Failed", "not now");
        let rules = vec![nth(0..2).answer(Answer::Hang), nth(2..4).answer(refused)];
        let bus = FakeSystemd::start(rules).expect("fake bus");
        let name = "a_question_stays_open_for_its_own_limit_alone";
        let output = bus
            .point(&mut crate::rerun::again(module_path!(), name))
            .env(CHILD, "1")
            .output()
            .expect("a process of its own");
        crate::rerun::passed(&output, name);
        let asked = bus.calls_to("SetUnitProperties");
        assert_eq!(asked.len(), 8, "four questions for five calls: {asked:?}");
    }
}
