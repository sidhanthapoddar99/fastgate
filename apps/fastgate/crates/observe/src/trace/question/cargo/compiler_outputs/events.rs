//! Translates path questions without suppressing or replacing them.

mod descriptor;
mod destination;

use super::super::fingerprints::descriptors::{Kind, Open};
use super::{
    Actor, CompilerOutputs, Directory, DirectoryLife, Interval, Name, argv, compiler, root,
};
use crate::trace::Parsed;
use crate::trace::question::{Act, Base, Kernel, Question, plain, target};
use std::path::{Path, PathBuf};

pub(in crate::trace::question) use descriptor::descriptor;

pub(in crate::trace::question) fn path(
    trace: &mut Parsed,
    question: &Question,
    args: &[&str],
    result: &str,
) {
    let time = time(trace);
    let Some(cargo) = trace
        .questions
        .as_mut()
        .and_then(|asked| asked.cargo.as_mut())
    else {
        return;
    };
    let actor = cargo.actor(question.pid);
    let Some(outputs) = &mut cargo.compiler_outputs else {
        return;
    };
    let path = target(question);
    match question.act {
        Act::Open if question.outcome.is_ok() => outputs.open(question, &path, result, actor, time),
        Act::Change if question.outcome.is_ok() => {
            outputs.change(question, &path, args, actor, time);
        }
        Act::Exec => {
            if let Some(output) = outputs.names.get_mut(&path) {
                output.phase = Name::Refused;
            }
        }
        Act::Stat | Act::ReadLink if outputs.names.contains_key(&path) => {
            outputs.probe(question, &path, args, actor, time);
        }
        _ if question.outcome.is_ok() => outputs.temporary_question(question, &path, actor, time),
        _ => {}
    }
}

pub(in crate::trace::question) fn exec(trace: &mut Parsed, pid: u32, name: &str, args: &[&str]) {
    let Some(cargo) = trace
        .questions
        .as_mut()
        .and_then(|asked| asked.cargo.as_mut())
    else {
        return;
    };
    let Some(actor) = compiler(cargo.actor(pid))
        .filter(|actor| actor.exec_pid == pid && actor.exec_order == trace.at as u64)
    else {
        return;
    };
    let Some(outputs) = &mut cargo.compiler_outputs else {
        return;
    };
    let index = if name == "execveat" { 2 } else { 1 };
    if let Some(decoded) = args.get(index).and_then(|args| argv::Outputs::decode(args))
        && outputs.names.keys().any(|path| decoded.contains(path))
    {
        outputs
            .argv
            .insert((actor.exec_order, actor.exec_pid), decoded);
    }
}

pub(in crate::trace::question) fn rename(
    trace: &mut Parsed,
    pid: u32,
    name: &str,
    args: &[&str],
    names: &[Option<PathBuf>],
) {
    if !matches!(name, "rename" | "renameat" | "renameat2") {
        return;
    }
    let time = time(trace);
    let Some(cargo) = trace
        .questions
        .as_mut()
        .and_then(|asked| asked.cargo.as_mut())
    else {
        return;
    };
    let actor = cargo.actor(pid);
    let Some(outputs) = &mut cargo.compiler_outputs else {
        return;
    };
    if let [Some(source), Some(destination)] = names {
        let plain = name != "renameat2" || args.get(4) == Some(&"0");
        if plain
            && let Some(compiler) = compiler(actor)
            && outputs.replace(source, destination, compiler, pid, time)
        {
            return;
        }
        outputs.mutation(source, name);
        outputs.mutation(destination, name);
    } else {
        outputs.refuse_all();
    }
}

fn time(trace: &Parsed) -> Interval {
    Interval {
        start: trace.call_start as u64,
        end: trace.at as u64,
    }
}

fn fd(text: &str) -> Option<i32> {
    text.split('<')
        .next()?
        .parse()
        .ok()
        .filter(|number| *number >= 0)
}

impl CompilerOutputs {
    fn open(
        &mut self,
        question: &Question,
        path: &Path,
        result: &str,
        actor: Option<Actor>,
        time: Interval,
    ) {
        let Some(number) = fd(result) else {
            self.refuse(path);
            return;
        };
        let call = (time.end, question.pid);
        self.replace_fd(question.pid, number, time);
        if let Some(Kernel::Path(actual)) = &question.kernel
            && actual != path
        {
            self.refuse(path);
            self.refuse(actual);
            return;
        }
        if self.names.contains_key(path) {
            self.open_destination(question, path, number, actor, time);
            return;
        }
        if self.temporary(path).is_none() {
            return;
        }
        let direct = matches!(&question.kernel, Some(Kernel::Path(actual)) if actual == path);
        if direct
            && let Some(actor) = compiler(actor)
            && source_open(question)
        {
            self.truncate_source(path, number, actor, call, time);
        } else if direct && question.flag("O_DIRECTORY") && question.flag("O_RDONLY") {
            self.temporary_question(question, path, actor, time);
        } else {
            self.refuse(path);
        }
    }

    fn change(
        &mut self,
        question: &Question,
        path: &Path,
        args: &[&str],
        actor: Option<Actor>,
        time: Interval,
    ) {
        if matches!(question.call, "rename" | "renameat" | "renameat2")
            || question.is_advisory_lock()
        {
            return;
        }
        if question.call == "utimensat" && self.names.contains_key(path) {
            self.timestamp_destination(question, path, args, actor, time);
            return;
        }
        if question.call == "linkat" && question.flag("AT_SYMLINK_FOLLOW") {
            self.refuse_all();
            return;
        }
        if let Some(actor) = compiler(actor)
            && self.own_change(question, path, actor, time)
        {
            return;
        }
        self.mutation(path, question.call);
    }

    fn own_change(
        &mut self,
        question: &Question,
        path: &Path,
        actor: Actor,
        time: Interval,
    ) -> bool {
        let call = (time.end, question.pid);
        if matches!(question.call, "mkdir" | "mkdirat")
            && path
                .parent()
                .is_some_and(|parent| self.parents.contains(parent))
            && plain(path)
        {
            if self.temporary.contains_key(path) {
                self.refuse(path);
            } else {
                self.temporary
                    .insert(path.to_owned(), Directory::new(actor, call));
            }
        } else if directory_removal(question)
            && let Some(dir) = self.temporary.get_mut(path)
        {
            if dir.check(Some(actor), time) {
                dir.remove(call);
            }
        } else if matches!(question.call, "unlink" | "unlinkat")
            && let Some(output) = self.names.get_mut(path)
        {
            output.unlink(actor, call, time);
        } else {
            return false;
        }
        true
    }

    fn temporary_question(
        &mut self,
        question: &Question,
        path: &Path,
        actor: Option<Actor>,
        time: Interval,
    ) {
        // The FD-only statx was already checked against the compiler's exact source open.
        if question.call == "statx"
            && question.path.as_os_str().is_empty()
            && matches!(question.base, Base::Descriptor(_))
        {
            return;
        }
        let Some(dir) = self.temporary.get_mut(path) else {
            if self.temporary(path).is_some() {
                self.refuse(path);
            }
            return;
        };
        if dir.check(actor, time) && matches!(question.act, Act::Stat | Act::Open | Act::List) {
            dir.questions.push((time.end, question.pid));
        } else {
            dir.phase = DirectoryLife::Refused;
        }
    }

    fn replace(
        &mut self,
        source: &Path,
        destination: &Path,
        actor: Actor,
        pid: u32,
        time: Interval,
    ) -> bool {
        let Some(parent) = source.parent() else {
            return false;
        };
        if Some(parent) == destination.parent()
            || parent.parent() != destination.parent()
            || root(&self.roots, source).is_none()
            || root(&self.roots, source) != root(&self.roots, destination)
        {
            return false;
        }
        let empty_allowed = self.declares(actor, destination);
        let Some(dir) = self.temporary.get_mut(parent) else {
            return false;
        };
        let Some(output) = self.names.get_mut(destination) else {
            return false;
        };
        let key = (time.end, pid);
        if !dir.check(Some(actor), time) {
            return false;
        }
        let Some(unlink) = output.replace(actor, key, time) else {
            return false;
        };
        dir.moved(
            source,
            destination,
            unlink,
            actor.call(time.end, pid),
            empty_allowed,
        )
    }

    fn mutation(&mut self, path: &Path, name: &str) {
        if !plain(path) || name == "truncate" {
            self.refuse_all();
            return;
        }
        let moves = matches!(
            name,
            "rename" | "renameat" | "renameat2" | "rmdir" | "unlinkat"
        );
        for (known, output) in &mut self.names {
            if affects(known, path, moves) {
                output.phase = Name::Refused;
            }
        }
        for (known, dir) in &mut self.temporary {
            if affects(known, path, moves) || path.starts_with(known) {
                dir.phase = DirectoryLife::Refused;
            }
        }
    }

    fn refuse_all(&mut self) {
        for output in self.names.values_mut() {
            output.phase = Name::Refused;
        }
        for dir in self.temporary.values_mut() {
            dir.phase = DirectoryLife::Refused;
        }
    }
}

fn affects(known: &Path, path: &Path, moves: bool) -> bool {
    known.starts_with(path)
        || path.file_name().is_some_and(|name| {
            known.file_name() == Some(name)
                || moves && known.ancestors().any(|dir| dir.file_name() == Some(name))
        })
}

fn directory_removal(question: &Question) -> bool {
    question.call == "rmdir" || question.call == "unlinkat" && question.flag("AT_REMOVEDIR")
}

fn writes(question: &Question) -> bool {
    ["O_WRONLY", "O_RDWR", "O_TRUNC", "O_CREAT", "O_APPEND"]
        .iter()
        .any(|flag| question.flag(flag))
}

fn source_open(question: &Question) -> bool {
    question.flag("O_CREAT")
        && question.flag("O_CLOEXEC")
        && (question.flag("O_WRONLY") || question.flag("O_RDWR"))
        && !["O_APPEND", "O_PATH", "O_TMPFILE", "O_DIRECTORY"]
            .into_iter()
            .any(|flag| question.flag(flag))
}
