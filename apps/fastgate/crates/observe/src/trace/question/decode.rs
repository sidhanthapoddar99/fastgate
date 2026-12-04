//! The narrow reading of one call. A path call gives one question per path it names, with its
//! exact outcome. The calls that name no path of the file tree but can still reach outside the
//! run have rules of their own. Every other call goes to the rules the other modes share.
//!
//! A call on a descriptor that names no path, which the tree made itself, asks nothing of the file
//! tree, and the log leaves it out. An exec is the exception: the kernel reads the file's first
//! bytes for the interpreter it loads from the tree, and a walk cannot, so it refuses the log.

use super::procfs::{self, Mapped};
use super::start::{self, Start, named};
use super::table::{Asks, CLONE_IOCTLS, CREAT_FLAGS, DESCRIPTOR_IOCTLS, ON_DESCRIPTOR, PATH_CALLS};
use super::{Act, Base, Kernel, Outcome, Question, cwd, output, rules};
use crate::trace::{Parsed, calls, fields};
use crate::{CargoScriptEpoch, Unkeyable, forbidden};
use std::path::{Path, PathBuf};

mod filesystem;

const NAMELESS_EXEC: &str = "an exec of a file with no name";

pub(in crate::trace) fn record(
    trace: &mut Parsed,
    pid: u32,
    name: &str,
    args: &[&str],
    result: &str,
    shared_files: bool,
) -> Option<()> {
    super::cargo::compiler_outputs::descriptor(trace, pid, name, args, result);
    super::cargo::Bookkeeping::script_descriptor_write(trace, pid, name, args, result);
    if super::cargo::fingerprints::descriptor(trace, pid, name, args, result)? {
        return Some(());
    }
    if super::cargo::writable::observe(trace, name, args, result, shared_files)?.is_some() {
        return Some(());
    }
    super::directory::record(trace, name, args, result)?;
    let Some(&(name, asks)) = PATH_CALLS.iter().find(|(call, _)| *call == name) else {
        return other(trace, pid, name, args, result);
    };
    if name == "openat2" && !plain_resolution(args.get(2)?)? {
        trace.faults.insert(Unkeyable::UnsupportedOperation(
            "openat2 with resolution flags".into(),
        ));
        return Some(());
    }
    let call = Call {
        pid,
        name,
        args,
        result,
        outcome: Outcome::parse(result)?,
    };
    let mut names = Vec::with_capacity(asks.len());
    for &asks in asks {
        names.push(call.ask(trace, asks)?);
    }
    let target = names.last().cloned().flatten();
    super::scratch::call(trace, name, args, call.outcome.is_ok(), &names)?;
    match asks[0].act {
        Act::Chdir if call.outcome.is_ok() => cwd::changed(trace, pid, target),
        // A docker client's inputs live in its daemon, out of the trace's sight.
        Act::Exec if target.as_deref().and_then(Path::file_name) == Some("docker".as_ref()) => {
            trace.faults.insert(Unkeyable::Docker);
        }
        Act::Exec if call.outcome.is_ok() => {
            super::cargo::compiler_outputs::exec(trace, pid, name, args);
            script_exec(trace, pid, name, args);
        }
        Act::Change if call.outcome.is_ok() => {
            super::cargo::compiler_outputs::rename(trace, pid, name, args, &names);
            super::cargo::fingerprints::rename(trace, pid, name, args, &names);
            output::renamed(trace, name, args, &names);
        }
        _ => {}
    }
    Some(())
}

fn script_exec(trace: &mut Parsed, pid: u32, call: &str, args: &[&str]) {
    let index = if call == "execveat" { 2 } else { 1 };
    if let (Some(argv), Some(envp), Some(asked)) = (
        args.get(index),
        args.get(index + 1),
        trace.questions.as_mut(),
    ) && let Some(cargo) = &mut asked.cargo
    {
        cargo.script_exec_arguments(
            CargoScriptEpoch {
                order: trace.at as u64,
                pid,
            },
            &asked.root,
            argv,
            envp,
        );
    }
}

/// A call that is not a path call: `ioctl`, a call with a narrow rule, or one the other modes'
/// rules read.
fn other(trace: &mut Parsed, pid: u32, name: &str, args: &[&str], result: &str) -> Option<()> {
    if matches!(name, "fstatfs" | "fstatfs64") {
        trace.faults.insert(Unkeyable::UnsupportedOperation(
            "a descriptor filesystem query".into(),
        ));
        return Some(());
    }
    if matches!(name, "fstat" | "fstat64") {
        if matches!(args.first().and_then(|arg| named(arg)),
            Some(Kernel::Path(path)) if path.starts_with("/proc"))
        {
            super::launch::proc_metadata(trace, pid);
        }
        return Some(());
    }
    if super::launch::attribute_call(trace, pid, name, args, result) {
        return Some(());
    }
    if name == "ioctl" {
        return ioctl(trace, pid, args, result);
    }
    if matches!(name, "fcntl" | "fcntl64") {
        return fcntl(trace, pid, name, args, result);
    }
    match rules::rule(name) {
        Some(rule) => rule(trace, pid, name, args, result),
        None => calls::record(trace, pid, name, args, result),
    }
}

fn fcntl(trace: &mut Parsed, pid: u32, name: &str, args: &[&str], result: &str) -> Option<()> {
    let command = *args.get(1)?;
    if super::fcntl_lock(command) {
        let call = Call {
            pid,
            name: if name == "fcntl64" {
                "fcntl64"
            } else {
                "fcntl"
            },
            args,
            result,
            outcome: Outcome::parse(result)?,
        };
        call.ask(trace, ON_DESCRIPTOR)?;
    } else if !matches!(
        command,
        "F_GETFD" | "F_GETFL" | "F_SETFD" | "F_SETFL" | "F_DUPFD" | "F_DUPFD_CLOEXEC"
    ) {
        trace
            .faults
            .insert(Unkeyable::UnsupportedOperation("fcntl command".into()));
    }
    Some(())
}

fn ioctl(trace: &mut Parsed, pid: u32, args: &[&str], result: &str) -> Option<()> {
    let request = *args.get(1)?;
    let outcome = Outcome::parse(result)?;
    if CLONE_IOCTLS.contains(&request) {
        if outcome.is_ok() {
            let call = Call {
                pid,
                name: "ioctl",
                args,
                result,
                outcome,
            };
            call.ask(trace, ON_DESCRIPTOR)?;
        }
        return Some(());
    }
    if !DESCRIPTOR_IOCTLS.contains(&request) && outcome.errno() != Some("ENOTTY") {
        trace
            .faults
            .insert(Unkeyable::UnsupportedOperation("ioctl".into()));
    }
    Some(())
}

struct Call<'a> {
    pid: u32,
    name: &'static str,
    args: &'a [&'a str],
    result: &'a str,
    outcome: Outcome,
}

impl Call<'_> {
    /// Logs one path of the call. Gives the absolute path it names, or `None` inside when it
    /// asks nothing of the file tree, and `None` outside when the line cannot be read.
    fn ask(&self, trace: &mut Parsed, asks: Asks) -> Option<Option<PathBuf>> {
        let Some(path) = self.path(asks)? else {
            return Some(None);
        };
        let base = match self.start(trace, asks, &path)? {
            Start::At(base) => base,
            Start::Pathless if asks.act == Act::Exec => {
                trace
                    .faults
                    .insert(Unkeyable::UnsupportedOperation(NAMELESS_EXEC.into()));
                return Some(None);
            }
            Start::Pathless
                if matches!(
                    self.name,
                    "fgetxattr"
                        | "flistxattr"
                        | "flock"
                        | "fcntl"
                        | "fcntl64"
                        | "fchmod"
                        | "fchown"
                        | "fchown32"
                        | "fsetxattr"
                        | "fremovexattr"
                ) =>
            {
                trace.faults.insert(Unkeyable::UnsupportedOperation(
                    "an operation on an unnamed descriptor".into(),
                ));
                return Some(None);
            }
            Start::Pathless if self.name == "faccessat2" => {
                trace.faults.insert(Unkeyable::UnsupportedOperation(
                    "an access probe of an unnamed descriptor".into(),
                ));
                return Some(None);
            }
            Start::Pathless => return Some(None),
        };
        let flags = self.flags(asks)?;
        let question = Question {
            order: trace.at as u64,
            pid: self.pid,
            call: self.name,
            act: asks.act,
            base,
            path,
            follow: asks.follow(&flags),
            outcome: self.outcome.clone(),
            kernel: self.returned(asks),
            flags,
        };
        if let (Some(Kernel::Path(opened)), Some(asked)) = (&question.kernel, &mut trace.questions)
        {
            asked.devices.note(opened, fields::char_device(self.result));
        }
        super::cargo::compiler_outputs::path(trace, &question, self.args, self.result);
        super::cargo::fingerprints::path(trace, &question, self.result, self.args.first().copied());
        admit(trace, question)
    }

    fn start(&self, trace: &mut Parsed, asks: Asks, path: &Path) -> Option<Start> {
        if path.is_absolute() {
            return Some(Start::At(Base::Root));
        }
        let dir = match asks.dir {
            Some(index) => Some(*self.args.get(index)?),
            None => None,
        };
        start::locate(trace, self.pid, dir, path)
    }

    /// The path argument. `None` inside when a `NULL` path made the call fail before any lookup.
    fn path(&self, asks: Asks) -> Option<Option<PathBuf>> {
        let Some(index) = asks.path else {
            return Some(Some(PathBuf::new()));
        };
        match *self.args.get(index)? {
            "NULL" if self.outcome.errno() == Some("EFAULT") => Some(None),
            // With a descriptor, a NULL path names the descriptor itself.
            "NULL" if asks.dir.is_some() => Some(Some(PathBuf::new())),
            "NULL" => None,
            text => fields::quoted(text).map(|path| Some(PathBuf::from(path))),
        }
    }

    fn flags(&self, asks: Asks) -> Option<String> {
        if matches!(self.name, "fcntl" | "fcntl64") {
            return self.args.get(1).map(|command| (*command).to_owned());
        }
        if self.name == "creat" {
            return Some(CREAT_FLAGS.into());
        }
        if self.name == "ioctl" {
            return self.args.get(1).map(|request| (*request).to_owned());
        }
        if matches!(self.name, "access" | "faccessat" | "faccessat2") {
            let mode = self.args.get(asks.path? + 1)?;
            return match self.name {
                "faccessat2" => {
                    let flags = self.args.get(3)?;
                    Some(if *flags == "0" {
                        (*mode).to_owned()
                    } else {
                        format!("{mode}|{flags}")
                    })
                }
                _ => Some((*mode).to_owned()),
            };
        }
        let Some(index) = asks.flags else {
            return Some(String::new());
        };
        let text = *self.args.get(index)?;
        if self.name == "openat2" {
            return open_how(text, "flags").map(str::to_owned);
        }
        Some(if text == "0" {
            String::new()
        } else {
            text.to_owned()
        })
    }

    /// Replies which carry evidence in addition to the return code.
    fn returned(&self, asks: Asks) -> Option<Kernel> {
        if !self.outcome.is_ok() {
            return None;
        }
        match asks.act {
            Act::Open => named(self.result),
            Act::FileSystem => filesystem::decode(self.args.last()?),
            _ => None,
        }
    }
}

/// Logs one question once its call is read. A path through a traced process's own `/proc` link
/// is first mapped to where the link leads. A question that names a credential path refuses the
/// log, and an exclusive create the run had not asked about becomes an output. Gives the absolute
/// path the question names, or `None` inside when it asks nothing of the file tree, and `None`
/// outside when the trace is not narrow.
pub(super) fn admit(trace: &mut Parsed, mut question: Question) -> Option<Option<PathBuf>> {
    if private(&question) {
        let target = question.base.directory().join(&question.path);
        trace.faults.insert(Unkeyable::ForbiddenPath);
        return Some(Some(target));
    }
    // Authorize the actual spelling before a proc link can turn it into a different path.
    // An unsuccessful probe still gives its ordinary path lookup outcome, but no filesystem reply.
    if question.act == Act::FileSystem && question.outcome.is_ok() {
        return filesystem::record(trace, question);
    }
    // An empty statx pathname without AT_EMPTY_PATH fails before looking up the base.
    if question.call == "statx"
        && question.path.as_os_str().is_empty()
        && !question.flag("AT_EMPTY_PATH")
        && question.outcome.errno() == Some("ENOENT")
    {
        return Some(None);
    }
    if super::launch::writes_pseudo_target(&question) {
        trace.faults.insert(Unkeyable::UnsupportedOperation(
            "a write to a pseudo-file".into(),
        ));
        return Some(None);
    }
    match procfs::map(trace, &mut question) {
        Mapped::Kept => {}
        Mapped::Nothing => {
            if question.act == Act::Open {
                super::launch::startup_boundary(trace, question.pid);
            }
            return Some(None);
        }

        Mapped::Refused(why) => {
            trace
                .faults
                .insert(Unkeyable::UnsupportedOperation(why.into()));
            return Some(None);
        }
    }
    let target = if question.path.as_os_str().is_empty() {
        question.base.directory().to_owned()
    } else {
        question.base.directory().join(&question.path)
    };
    if private(&question) {
        trace.faults.insert(Unkeyable::ForbiddenPath);
        return Some(Some(target));
    }
    super::cargo::Bookkeeping::script_path_write(trace, &question);
    if trace
        .questions
        .as_mut()?
        .cargo
        .as_mut()
        .is_some_and(|cargo| cargo.project(&question))
    {
        return Some(Some(target));
    }
    let made = output::classify(trace, &question);
    let asked = trace.questions.as_mut()?;
    match made {
        output::Made::Question => asked.push(question),
        output::Made::Output => asked.push_output(question),
    }
    Some(Some(target))
}

/// One field of `openat2`'s `open_how`, as strace prints it: `{flags=O_RDONLY, resolve=0}`.
fn open_how<'a>(text: &'a str, field: &str) -> Option<&'a str> {
    text.strip_prefix('{')?
        .strip_suffix('}')?
        .split(", ")
        .find_map(|part| part.strip_prefix(field)?.strip_prefix('='))
}

/// Whether `openat2` resolves its path the ordinary way. Its resolution flags change how links,
/// mounts and `..` are crossed, which the log does not model.
fn plain_resolution(how: &str) -> Option<bool> {
    how.strip_prefix('{')?;
    Some(open_how(how, "resolve").is_none_or(|resolve| resolve == "0"))
}

/// A question that names a credential path, by how it was spelled or by the kernel's name.
fn private(question: &Question) -> bool {
    forbidden(question.base.directory())
        || forbidden(&question.path)
        || question.kernel.as_ref().is_some_and(|kernel| match kernel {
            Kernel::Path(path) | Kernel::Deleted(path) => forbidden(path),
            Kernel::Object(_) | Kernel::FileSystem { .. } => false,
        })
}
