//! One question log from the logs of a unit's children, which run one after another.

use fastgate_observe::{
    CargoCompilerOverwrite, CargoFingerprintRewrite, CargoOutputReplacement, CargoProgramCall,
    CargoScripts, ColdCargoMount, OpenedDevices, Question, QuestionLog,
};
use std::collections::BTreeSet;

/// Joins the complete logs of children that ran in this order into one log. Each child's orders
/// are moved above every order of the children before it, so the joined orders keep the order
/// the calls returned in, and an output a child made stays before a later child's question about
/// it. Every log must be for the same checkout and start in the same directory, because a joined
/// log has one of each; otherwise the reason is returned. Each part came from a closed launch's
/// narrow trace, so the joined log is a recorded one.
pub(super) fn logs(logs: impl IntoIterator<Item = QuestionLog>) -> Result<QuestionLog, String> {
    let mut logs = logs.into_iter();
    let first = logs
        .next()
        .ok_or_else(|| "a unit with no recorded child has no log".to_owned())?;
    let (root, cwd) = (first.root().to_owned(), first.cwd().to_owned());
    let mut joined = Joined::default();
    let mut cargo_home = first.cargo_home().cloned();
    let mut devices = OpenedDevices::default();
    let mut scratch = None;
    for log in std::iter::once(first).chain(logs) {
        if log.root() != root || log.cwd() != cwd {
            return Err("the children of one unit started in different directories".into());
        }
        if cargo_home.as_ref() != log.cargo_home() {
            cargo_home = None;
        }
        devices.merge(log.opened_devices().unwrap_or(&OpenedDevices::default()));
        let offset = joined.offset;
        joined.add(&log)?;
        if log.private_scratch().is_some() {
            if scratch.is_some() {
                return Err("separate launches claimed private temporary directories".into());
            }
            scratch = Some((log, offset));
        }
    }
    let joined =
        QuestionLog::from_parts(root, cwd, joined.questions, joined.outputs, joined.groups)
            .with_launch_evidence(
                (!joined.launch_unverified).then_some(joined.launches),
                joined.projected_openings,
                joined.go_startup_probes,
            )
            .with_verified_cargo_calls(joined.cargo_calls)
            .with_cargo_home(cargo_home)
            .with_cold_cargo_mount(joined.cold_mount)
            .with_cargo_program_calls(joined.cargo_programs)
            .with_cargo_fingerprints(joined.fingerprints)
            .with_cargo_output_replacements(joined.replacements)
            .with_cargo_compiler_overwrites(joined.overwrites)
            .with_cargo_scripts(joined.scripts)
            .with_no_controlling_terminal(!joined.terminal_unverified)
            .with_opened_devices(devices);
    match scratch {
        Some((child, offset)) => {
            joined
                .with_shifted_scratch_from(&child, offset)
                .ok_or_else(|| {
                    "the private temporary directory was touched before its held launch".into()
                })
        }
        None => Ok(joined),
    }
}

#[derive(Default)]
struct Joined {
    questions: Vec<Question>,
    outputs: Vec<Question>,
    projected_openings: Vec<Question>,
    go_startup_probes: Vec<(u64, u64)>,
    cargo_calls: Vec<(u64, u32)>,
    cargo_programs: Vec<CargoProgramCall>,
    fingerprints: Vec<CargoFingerprintRewrite>,
    replacements: Vec<CargoOutputReplacement>,
    overwrites: Vec<CargoCompilerOverwrite>,
    scripts: Option<CargoScripts>,
    cold_mount: Option<ColdCargoMount>,
    groups: usize,
    launches: Vec<[u8; 32]>,
    launch_unverified: bool,
    terminal_unverified: bool,
    pids: BTreeSet<u32>,
    /// The first order the next child's calls may take.
    offset: u64,
}

impl Joined {
    fn add(&mut self, log: &QuestionLog) -> Result<(), String> {
        self.terminal_unverified |= !log.no_controlling_terminal();
        match log.recorded_launches() {
            Some(launches) => self.launches.extend_from_slice(launches),
            None => self.launch_unverified = true,
        }
        let pids: BTreeSet<_> = log
            .questions()
            .iter()
            .chain(log.outputs())
            .chain(log.projected_openings())
            .map(|question| question.pid)
            .chain(log.verified_cargo_calls().iter().map(|&(_, pid)| pid))
            .chain(
                log.cargo_program_calls()
                    .iter()
                    .flat_map(|call| [call.pid, call.exec_pid]),
            )
            .chain(
                log.cargo_scripts()
                    .into_iter()
                    .flat_map(|scripts| scripts.file_writes.iter().map(|write| write.pid)),
            )
            .collect();
        if let Some(pid) = pids.intersection(&self.pids).next() {
            return Err(format!("separate child launches reused PID {pid}"));
        }
        self.pids.extend(pids);
        let overflow = || "a unit's joined log has more calls than it can number".to_owned();
        if let Some(mut proof) = log.cold_cargo_mount().cloned() {
            if self.cold_mount.is_some() {
                return Err("separate Cargo launches claimed the same cold mount".into());
            }
            proof.shift_orders(self.offset).ok_or_else(overflow)?;
            self.cold_mount = Some(proof);
        }
        self.add_cargo_evidence(log).ok_or_else(overflow)?;
        let mut next = self.offset;
        for (from, to) in [
            (log.questions(), &mut self.questions),
            (log.outputs(), &mut self.outputs),
            (log.projected_openings(), &mut self.projected_openings),
        ] {
            for question in from {
                let mut question = question.clone();
                question.order = question
                    .order
                    .checked_add(self.offset)
                    .ok_or_else(overflow)?;
                next = next.max(question.order.checked_add(1).ok_or_else(overflow)?);
                to.push(question);
            }
        }
        for &(exec, open) in log.go_startup_probes() {
            self.go_startup_probes.push((
                exec.checked_add(self.offset).ok_or_else(overflow)?,
                open.checked_add(self.offset).ok_or_else(overflow)?,
            ));
        }
        for &(order, pid) in log.verified_cargo_calls() {
            let order = order.checked_add(self.offset).ok_or_else(overflow)?;
            next = next.max(order.checked_add(1).ok_or_else(overflow)?);
            self.cargo_calls.push((order, pid));
        }
        if let Some(order) = log
            .cargo_scripts()
            .and_then(|scripts| scripts.file_writes.iter().map(|write| write.order).max())
        {
            next = next.max(
                order
                    .checked_add(self.offset)
                    .and_then(|order| order.checked_add(1))
                    .ok_or_else(overflow)?,
            );
        }
        self.offset = next;
        self.groups = self
            .groups
            .checked_add(log.unmarked_groups())
            .ok_or_else(overflow)?;
        Ok(())
    }

    fn add_cargo_evidence(&mut self, log: &QuestionLog) -> Option<()> {
        if let Some(scripts) = log.cargo_scripts() {
            self.scripts
                .get_or_insert_with(CargoScripts::default)
                .append(scripts.clone(), self.offset)?;
        }
        for mut call in log.cargo_program_calls().iter().copied() {
            call.shift_orders(self.offset)?;
            self.cargo_programs.push(call);
        }
        for mut rewrite in log.cargo_fingerprints().iter().cloned() {
            rewrite.shift_orders(self.offset)?;
            self.fingerprints.push(rewrite);
        }
        for mut replacement in log.cargo_output_replacements().iter().cloned() {
            replacement.shift_orders(self.offset)?;
            self.replacements.push(replacement);
        }
        for mut overwrite in log.cargo_compiler_overwrites().iter().cloned() {
            overwrite.shift_orders(self.offset)?;
            self.overwrites.push(overwrite);
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_observe::{Act, Base, Follow, Outcome};
    use std::path::{Path, PathBuf};

    fn open(order: u64, pid: u32, path: &str) -> Question {
        Question {
            order,
            pid,
            call: "openat",
            act: Act::Open,
            base: Base::Cwd("/p/app".into()),
            path: path.into(),
            follow: Follow::Follow,
            flags: "O_RDONLY".into(),
            outcome: Outcome::Ok,
            kernel: None,
        }
    }

    fn log(
        cwd: &str,
        questions: Vec<Question>,
        outputs: Vec<Question>,
        groups: usize,
    ) -> QuestionLog {
        QuestionLog::from_parts("/p".into(), cwd.into(), questions, outputs, groups)
    }

    #[test]
    fn joined_children_keep_a_device_number_only_while_their_opens_agree() {
        let null = Path::new("/dev/null");
        let child = |pid, number| {
            let mut opened = OpenedDevices::default();
            opened.note(null, number);
            log("/p/app", vec![open(0, pid, "/dev/null")], Vec::new(), 0)
                .with_opened_devices(opened)
        };
        let agreeing = logs([child(7, Some((1, 3))), child(8, Some((1, 3)))]).unwrap();
        assert_eq!(agreeing.opened_device(null), Some((1, 3)));
        let replaced = logs([child(7, Some((1, 3))), child(8, Some((1, 5)))]).unwrap();
        assert_eq!(replaced.opened_device(null), None);
        let unnamed = logs([child(7, Some((1, 3))), child(8, None)]).unwrap();
        assert_eq!(unnamed.opened_device(null), None);
    }

    #[test]
    fn a_later_childs_calls_are_numbered_after_every_earlier_call() {
        let preflight = log(
            "/p/app",
            vec![open(0, 7, "a.cfg"), open(2, 7, "b.cfg")],
            vec![open(1, 8, "made")],
            1,
        );
        let check = log(
            "/p/app",
            vec![open(0, 9, "made"), open(1, 9, "b.ts")],
            Vec::new(),
            2,
        );
        let joined = logs([preflight, check]).expect("one log");
        let orders: Vec<_> = joined
            .questions()
            .iter()
            .map(|question| (question.order, question.path.clone()))
            .collect();
        let path = PathBuf::from;
        assert_eq!(
            orders,
            [
                (0, path("a.cfg")),
                (2, path("b.cfg")),
                (3, path("made")),
                (4, path("b.ts"))
            ]
        );
        assert_eq!(
            joined.outputs()[0].order,
            1,
            "the output stays before the question about it"
        );
        assert_eq!(joined.unmarked_groups(), 3);
        assert_eq!(
            (joined.root(), joined.cwd()),
            (Path::new("/p"), Path::new("/p/app"))
        );
    }

    #[test]
    fn children_in_different_directories_or_none_give_no_log() {
        let one = log("/p/app", vec![open(0, 7, "a")], Vec::new(), 0);
        let other = log("/p/web", vec![open(0, 8, "a")], Vec::new(), 0);
        assert!(logs([one, other]).is_err());
        assert!(logs([]).is_err());
    }

    #[test]
    fn an_empty_child_takes_no_order() {
        let empty = log("/p/app", Vec::new(), Vec::new(), 0);
        let check = log("/p/app", vec![open(0, 7, "b.ts")], Vec::new(), 0);
        let joined = logs([empty, check]).expect("one log");
        assert_eq!(joined.questions()[0].order, 0);
    }

    #[test]
    fn a_pid_seen_in_two_separate_launches_gives_no_joined_log() {
        let one = log("/p/app", vec![open(0, 7, "a")], Vec::new(), 0);
        let other = log("/p/app", Vec::new(), vec![open(0, 7, "b")], 0);
        let error = logs([one, other]).expect_err("PID reuse is ambiguous");
        assert!(error.contains("PID 7"), "{error}");
    }

    #[test]
    fn cargo_lineage_follows_rebased_orders_without_extending_to_other_calls() {
        let one = log("/p/app", vec![open(2, 7, "a")], Vec::new(), 0)
            .with_verified_cargo_calls(vec![(2, 7)]);
        let two = log(
            "/p/app",
            vec![open(0, 8, "b"), open(1, 8, "c")],
            Vec::new(),
            0,
        )
        .with_verified_cargo_calls(vec![(1, 8)]);
        let joined = logs([one, two]).unwrap();
        assert!(joined.verified_cargo_call(2, 7));
        assert!(!joined.verified_cargo_call(3, 8));
        assert!(joined.verified_cargo_call(4, 8));
        assert!(!joined.verified_cargo_call(1, 8));
    }
}
