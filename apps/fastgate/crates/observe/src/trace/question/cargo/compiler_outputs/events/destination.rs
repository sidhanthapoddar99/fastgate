//! Exact generation transitions for a compiler's pre-existing destination.

use super::{Actor, CompilerOutputs, Interval, Kind, Name, Open, fd, source_open, writes};
use crate::cargo::{Program, compiler_output::Inode};
use crate::trace::question::cargo::compiler_outputs::compiler;
use crate::trace::question::{Act, Base, Kernel, Question};
use std::path::Path;

impl CompilerOutputs {
    pub(super) fn open_destination(
        &mut self,
        question: &Question,
        path: &Path,
        fd: i32,
        actor: Option<Actor>,
        time: Interval,
    ) {
        let call = (time.end, question.pid);
        let declared = compiler(actor).is_some_and(|actor| self.declares(actor, path));
        let output = self
            .names
            .get_mut(path)
            .expect("known compiler destination");
        let Some(actor) = actor else {
            output.phase = Name::Refused;
            return;
        };
        let direct = matches!(&question.kernel, Some(Kernel::Path(actual)) if actual == path);
        let sidecar = path.extension().is_some_and(|extension| extension == "d");
        let kind = if direct && sidecar && declared && overwrite_open(question) {
            output.truncate(actor, call, time).then_some(Kind::Truncate)
        } else if direct && question.flag("O_RDONLY") && !writes(question) {
            output.opened(call, time).then_some(Kind::Read)
        } else {
            output.phase = Name::Refused;
            None
        };
        if let Some(kind) = kind {
            self.descriptors.install(
                fd,
                Open {
                    path: path.to_owned(),
                    call,
                    actor,
                    kind,
                    end: time.end,
                },
            );
        }
    }

    pub(super) fn probe(
        &mut self,
        question: &Question,
        path: &Path,
        args: &[&str],
        actor: Option<Actor>,
        time: Interval,
    ) {
        let declared = compiler(actor).filter(|actor| self.declares(*actor, path));
        let output = self
            .names
            .get_mut(path)
            .expect("known compiler destination");
        let stat = (question.call == "statx" && question.outcome.is_ok())
            .then(|| args.get(4).and_then(|result| Inode::decode(result)))
            .flatten();
        let readlink = question.act == Act::ReadLink && question.outcome.errno() == Some("EINVAL");
        let call = (time.end, question.pid);
        if output.ready() && actor.is_some() && (stat.is_some() || readlink) {
            if output.opened(call, time)
                && let Some(stat) = stat
            {
                output.sample(stat);
            }
        } else if matches!(output.phase, Name::Old)
            && (declared.is_some() && readlink
                || (declared.is_some()
                    || actor.is_some_and(|actor| actor.program == Program::Cargo))
                    && stat.is_some_and(|stat| stat.matches(output.before)))
        {
            output.old_probe(declared, call, time);
        } else {
            output.phase = Name::Refused;
        }
    }

    pub(super) fn timestamp_destination(
        &mut self,
        question: &Question,
        path: &Path,
        args: &[&str],
        actor: Option<Actor>,
        time: Interval,
    ) {
        let authorized = matches!(question.base, Base::Descriptor(_))
            && question.path.as_os_str().is_empty()
            && actor.is_some_and(|actor| actor.program == Program::Cargo)
            && args.get(1) == Some(&"NULL")
            && args.first().and_then(|text| fd(text)).is_some_and(|fd| {
                self.descriptors.get(question.pid, fd).is_some_and(|open| {
                    open.path == path
                        && open.call.1 == question.pid
                        && Some(open.actor) == actor
                        && open.kind == Kind::Read
                        && open.end < time.start
                })
            });
        if let Some(output) = self.names.get_mut(path) {
            if authorized {
                output.timestamp((time.end, question.pid), time);
            } else {
                output.phase = Name::Refused;
            }
        }
    }
}

fn overwrite_open(question: &Question) -> bool {
    source_open(question) && question.flag("O_WRONLY") && question.flag("O_TRUNC")
}
