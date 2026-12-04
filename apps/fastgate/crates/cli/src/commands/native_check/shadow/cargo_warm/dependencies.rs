//! Follow verified compiler reads to producers in the same Cargo run.

use super::compiler::{Calls, Epoch};
use super::units::Unit;
use fastgate_answer::Stamp;
use fastgate_observe::{Act, CargoProgram, Kernel, Question};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

fn output_owners<'a>(units: &'a [Unit<'a>]) -> BTreeMap<&'a Path, Option<Epoch>> {
    let mut owners = BTreeMap::new();
    for unit in units {
        for output in &unit.artifact.outputs {
            let owner = unit.compiled.as_ref().map(|compiler| compiler.epoch);
            owners
                .entry(output.as_path())
                .and_modify(|owner| *owner = None)
                .or_insert(owner);
        }
    }
    owners
}

#[derive(Default)]
pub(super) struct EpochInputs {
    reads: BTreeMap<Epoch, BTreeSet<Epoch>>,
    unproved: BTreeSet<Epoch>,
}

impl EpochInputs {
    pub(super) fn of(
        calls: &Calls<'_>,
        units: &[Unit<'_>],
        validated: &BTreeMap<PathBuf, Stamp>,
        target: &Path,
    ) -> Self {
        let owners = output_owners(units);
        let mut found = Self::default();
        for question in calls.log.questions() {
            let Some(program) = calls.program(question).filter(|call| {
                matches!(
                    call.program,
                    CargoProgram::ClippyDriver | CargoProgram::Rustc
                )
            }) else {
                continue;
            };
            let Some(path) = may_read(question) else {
                continue;
            };
            if !path.starts_with(target) || validated.contains_key(path) {
                continue;
            }
            let epoch = Epoch::of(program);
            match owners.get(path).copied().flatten() {
                Some(owner) if owner != epoch => {
                    found.reads.entry(epoch).or_default().insert(owner);
                }
                Some(_) => {}
                None => {
                    found.unproved.insert(epoch);
                }
            }
        }
        found
    }

    pub(super) fn closure(
        &self,
        epoch: Epoch,
        units: &BTreeMap<Epoch, &Unit<'_>>,
    ) -> Option<BTreeSet<Epoch>> {
        let mut all = BTreeSet::new();
        let mut queue = vec![epoch];
        while let Some(epoch) = queue.pop() {
            if !all.insert(epoch) {
                continue;
            }
            if self.unproved.contains(&epoch) || !units.contains_key(&epoch) {
                return None;
            }
            queue.extend(self.reads.get(&epoch).into_iter().flatten().copied());
        }
        Some(all)
    }
}

fn may_read(question: &Question) -> Option<&Path> {
    match &question.kernel {
        Some(Kernel::Path(path))
            if question.act == Act::Open
                && question.outcome.is_ok()
                && (question.flag("O_RDONLY") || question.flag("O_RDWR"))
                && !question.flag("O_DIRECTORY")
                && !question.flag("O_PATH")
                && !question.flag("O_TRUNC") =>
        {
            Some(path)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_observe::{Base, Follow, Outcome};

    #[test]
    fn a_read_write_open_can_consume_another_compilers_output() {
        let output = Path::new("/target/deps/lib-other.rmeta");
        let mut question = Question {
            order: 8,
            pid: 21,
            call: "openat",
            act: Act::Open,
            base: Base::Root,
            path: output.to_owned(),
            follow: Follow::Follow,
            flags: "O_RDWR|O_CLOEXEC".into(),
            outcome: Outcome::Ok,
            kernel: Some(Kernel::Path(output.to_owned())),
        };
        assert_eq!(may_read(&question), Some(output));
        question.flags = "O_RDWR|O_TRUNC|O_CLOEXEC".into();
        assert_eq!(may_read(&question), None);
    }
}
