//! The walk of one question log: each call's path resolved from where it started, its logged
//! outcome checked against the live tree, and what it asked added to the shape.
//!
//! A call about a name the run made earlier is about its own output and is left out; so is the
//! making call, whose folder is asked about instead, because the make needed that folder. A call
//! that changed a name the run did not make refuses the record, except in a build lane's
//! artifacts, where mutations are set aside for the artifacts' own proof. Every folder walked
//! through is entered, except the checkout and the
//! folders above it, which say where the checkout is and not what the run asked.

mod access;
mod cargo;
mod changes;
mod exec;
mod filesystem;
mod host;
mod listing;
mod outcome;
mod output;
pub(crate) mod terminal;

pub use terminal::proves_terminal_open;

use crate::live::{Ending, Live, Spot, Step, Trail, errno_name};
use crate::walked::{Collect, Present, Seen};
use crate::{CargoGeneratedOpens, Certified, NO_KERNEL_NAME, Refusal};
use cargo::DirectoryEvidence;
use changes::{Changes, Role};
use fastgate_answer::{Kind, LastLink, Stamp, shared_temp_path};
use fastgate_observe::{Act, Base, Follow, Kernel, Outcome, Question, QuestionLog};
use fastgate_tree::{Ask, Label};
use outcome::{Found, Miss};
use rustix::io::Errno;
use std::path::Path;

pub(crate) struct Walker<'w, 'r> {
    live: &'w mut Live,
    collect: &'w mut Collect<'r>,
    changes: Changes,
    certified: Certified,
    go_cpu: exec::GoCpuProbes,
    cargo: bool,
    no_controlling_terminal: bool,
}

/// Walks every call of `log` and the folders of the run's outputs.
pub(crate) fn walk(
    log: &QuestionLog,
    live: &mut Live,
    collect: &mut Collect,
    certified: Certified,
    cargo: bool,
) -> Result<(), Refusal> {
    if log.root() != collect.roots().checkout() {
        let log = log.root().to_owned();
        return Err(Refusal::OtherCheckout { log });
    }
    let changes = Changes::of(log);
    for name in changes.made() {
        collect.made(name);
    }
    let generated = if cargo {
        cargo::generated(log, collect.roots())
    } else {
        Vec::new()
    };
    let mut walker = Walker {
        live,
        collect,
        changes,
        certified,
        go_cpu: exec::GoCpuProbes::of(log),
        cargo,
        no_controlling_terminal: log.no_controlling_terminal(),
    };
    let questions = log.questions();
    for (index, question) in questions.iter().enumerate() {
        if !walker.generated(question, &generated)
            && !walker.go_cpu.is_resource_open(question.order)
        {
            walker.question(question, changes::role(questions, index), &generated)?;
        }
    }
    for output in log.outputs() {
        if !walker.generated(output, &generated) {
            walker.folder_of(output, &generated)?;
        }
    }
    Ok(())
}

/// Includes one dependency a tool adapter recovered from its own verified evidence.
pub(crate) fn input(
    live: &mut Live,
    collect: &mut Collect<'_>,
    path: &Path,
) -> Result<std::path::PathBuf, Refusal> {
    let mut walker = Walker {
        live,
        collect,
        changes: Changes::default(),
        certified: Certified::default(),
        go_cpu: exec::GoCpuProbes::default(),
        cargo: false,
        no_controlling_terminal: false,
    };
    let trail = walker.live.resolve(path, LastLink::Follow)?;
    walker.steps(&trail)?;
    let (label, found) = walker.end(&trail)?;
    let ask = match found {
        Found::Object(Kind::File) => Ask::READ,
        Found::Error(Some("ENOENT")) => Ask::EXISTS,
        _ => {
            return Err(Refusal::Unanswerable {
                label: label.to_string(),
                field: "artifact input",
            });
        }
    };
    walker.collect.ask(&label, ask)?;
    Ok(trail.end.path().to_owned())
}

impl Walker<'_, '_> {
    fn question(
        &mut self,
        question: &Question,
        role: Role,
        generated: &[CargoGeneratedOpens],
    ) -> Result<(), Refusal> {
        let names = changes::names(question);
        check_names(&names)?;
        let path = changes::spelled(question);
        if question.act == Act::FileSystem
            && let Some(Kernel::FileSystem { magic, flags }) = &question.kernel
        {
            return self.filesystem(question, &path, *magic, *flags, generated);
        }
        if fastgate_tree::host_pseudo_path(&path) {
            return self.host(question, &path);
        }
        if let [spelled, kernel] = names.as_slice()
            && question.act == Act::Open
            && question.outcome.is_ok()
            && spelled == kernel
            && (!self.cargo || !self.collect.roots().in_artifacts(kernel))
            && self.changes.own(kernel, question.order, false)
        {
            Self::refuse_fifo(
                question,
                &self.live.resolve(kernel, last_link(question.follow))?.end,
            )?;
            return Ok(());
        }
        if self.set_aside(question, role, &names)? {
            self.collect.defer(&names[0]);
            if self.prior_scratch_input(question, role, &names[0]) {
                self.collect.scratch_input(&names[0]);
            }
            return Ok(());
        }
        match role {
            Role::Asks => self.ask(question, false, generated),
            Role::Writes => self.ask(question, true, generated),
            Role::Makes => self.folder_of(question, generated),
            Role::Changes => Err(refuse_change(question, &names[0])),
        }
    }

    fn prior_scratch_input(&self, question: &Question, role: Role, path: &Path) -> bool {
        if self.cargo {
            role == Role::Writes && !cargo::makes_bytes(question, path)
        } else {
            role != Role::Makes
        }
    }

    /// Whether this successful mutation belongs to a build lane's artifacts.
    fn set_aside(
        &mut self,
        question: &Question,
        role: Role,
        names: &[std::path::PathBuf],
    ) -> Result<bool, Refusal> {
        let roots = self.collect.roots();
        if role == Role::Asks || !names.iter().all(|name| roots.in_artifacts(name)) {
            return Ok(false);
        }
        let last = last_link(question.follow);
        let trail = self.live.resolve(&changes::spelled(question), last)?;
        Self::refuse_fifo(question, &trail.end)?;
        // A current alias, or a missing ancestor, cannot establish either where the call
        // wrote or which artifact produced its inputs.
        Ok(trail.end.path() == names[0])
    }

    fn ask(
        &mut self,
        question: &Question,
        writes: bool,
        generated: &[CargoGeneratedOpens],
    ) -> Result<(), Refusal> {
        let last = last_link(question.follow);
        let trail = self.live.resolve(&changes::spelled(question), last)?;
        if self.terminal_open(question, &trail)? {
            return Ok(());
        }
        Self::refuse_fifo(question, &trail.end)?;
        let device = self.kernel_device(question, &trail)?;
        if writes && device != Some(fastgate_answer::KernelDevice::Null) {
            return Err(refuse_change(question, trail.end.path()));
        }
        let directory = cargo::directory_metadata(question, &trail, generated);
        self.steps_for(&trail, &directory)?;
        let (label, found) = self.end(&trail)?;
        let mut ask = match self.access(question, &trail, found)? {
            Some(ask) => ask,
            None => outcome::ask(question, found, device.is_some())
                .map_err(|miss| miss_of(question, &trail, found, miss))?,
        };
        if matches!(ask, Ask::READ | Ask::STAT | Ask::EXISTS)
            && let Ending::Found { spot, stamp } = &trail.end
            && directory(spot, stamp) == DirectoryEvidence::Written
        {
            ask = match ask {
                Ask::EXISTS => Ask::EXISTS | Ask::STABLE_DIRECTORY,
                _ => Ask::STABLE_DIRECTORY,
            };
        }
        if ask == Ask::ENTER && shared_temp_path(trail.end.path()) {
            // A terminal chdir is not merely a hop on the way to another input.
            ask |= Ask::EXISTS;
        }
        self.collect.ask(&label, ask)?;
        if matches!(found, Found::Object(Kind::File))
            && self.collect.roots().in_artifacts(trail.end.path())
            && (!self.cargo || ask.intersects(Ask::READ | Ask::EXEC))
        {
            self.collect.scratch_input(trail.end.path());
        }
        self.follow_up(question, &trail, &label, ask)?;
        self.verify(question, &trail)
    }

    fn refuse_fifo(question: &Question, end: &Ending) -> Result<(), Refusal> {
        if question.act == Act::Open
            && question.outcome.is_ok()
            && let Ending::Found { spot, stamp } = end
            && stamp.kind() == Kind::Fifo
        {
            return Err(Refusal::Unanswered {
                order: question.order,
                call: question.call,
                path: spot.path.clone(),
            });
        }
        Ok(())
    }

    /// Records every folder and link a lookup passed through.
    fn steps(&mut self, trail: &Trail) -> Result<(), Refusal> {
        self.steps_for(trail, |_, _| DirectoryEvidence::Ordinary)
    }

    fn steps_for(
        &mut self,
        trail: &Trail,
        directory: impl Fn(&Spot, &Stamp) -> DirectoryEvidence,
    ) -> Result<(), Refusal> {
        for step in &trail.steps {
            match step {
                Step::Enter { spot, stamp } => {
                    let evidence = directory(spot, stamp);
                    if evidence == DirectoryEvidence::Created {
                        continue;
                    }
                    let label = self.collect.observe(spot, present(*stamp, None))?;
                    if stamp.kind() != Kind::Directory {
                        self.collect.ask(&label, Ask::EXISTS)?;
                    } else if !self.collect.roots().above_checkout(&spot.path) {
                        let ask = if evidence == DirectoryEvidence::Written {
                            Ask::ENTER | Ask::STABLE_DIRECTORY
                        } else {
                            Ask::ENTER
                        };
                        self.collect.ask(&label, ask)?;
                    }
                }
                Step::Link {
                    spot,
                    stamp,
                    target,
                } => {
                    let link = Some(target.clone());
                    let label = self.collect.observe(spot, present(*stamp, link))?;
                    self.collect.ask(&label, Ask::LINK)?;
                }
            }
        }
        Ok(())
    }

    /// Records where a lookup ended and says what was found there.
    fn end(&mut self, trail: &Trail) -> Result<(Label, Found), Refusal> {
        if let Some(blocker) = trail.blocking_object() {
            let label = self.collect.roots().label(&blocker.path)?;
            return Ok((label, Found::Error(errno_name(Errno::NOTDIR))));
        }
        match &trail.end {
            Ending::Found { spot, stamp } => {
                let link = match stamp.kind() {
                    Kind::Link => Some(self.link_target(spot, *stamp)?),
                    _ => None,
                };
                let label = self.collect.observe(spot, present(*stamp, link))?;
                Ok((label, Found::Object(stamp.kind())))
            }
            Ending::Missing { spot, errno } => {
                self.keep_shared_parent(&spot.path)?;
                let seen = match *errno {
                    Errno::NOENT => Seen::Absent,
                    errno => Seen::Denied(errno.raw_os_error()),
                };
                let label = self.collect.observe(spot, seen)?;
                Ok((label, Found::Error(errno_name(*errno))))
            }
        }
    }

    fn keep_shared_parent(&mut self, missing: &Path) -> Result<(), Refusal> {
        let Some(parent) = missing.parent().filter(|path| shared_temp_path(path)) else {
            return Ok(());
        };
        let roots = self.collect.roots();
        if !roots.above_checkout(parent) {
            let label = roots.label(parent)?;
            if self.collect.stamp(&label).is_some() {
                // Replaying a failed child lookup needs this directory's whole stamp.
                self.collect.ask(&label, Ask::EXISTS)?;
            }
        }
        Ok(())
    }

    fn link_target(&self, spot: &Spot, stamp: Stamp) -> Result<Vec<u8>, Refusal> {
        let (again, target) = self.live.link(spot)?;
        if again == stamp {
            Ok(target)
        } else {
            let path = spot.path.clone();
            Err(Refusal::Moved { path })
        }
    }

    /// The reads a found object needs beyond its lookup: an executed file's interpreters, the
    /// header an `ENOEXEC` needs, and a listed folder's names.
    fn follow_up(
        &mut self,
        question: &Question,
        trail: &Trail,
        label: &Label,
        ask: Ask,
    ) -> Result<(), Refusal> {
        let Ending::Found { spot, stamp } = &trail.end else {
            return Ok(());
        };
        if question.act == Act::Exec && question.outcome.is_ok() {
            exec::interpreters(self, spot, *stamp)?;
            self.go_cpu.prove(self.live, question.order, spot, *stamp)?;
        }
        if question.outcome.errno() == Some("ENOEXEC")
            && !exec::unrunnable(self.live, spot, *stamp)?
        {
            let found = Found::Object(stamp.kind());
            return Err(miss_of(question, trail, found, Miss::Mismatch));
        }
        if ask.contains(Ask::LIST) && !self.collect.listed(label) {
            self.listing(spot, label)?;
        }
        Ok(())
    }

    /// Checks the kernel's name for what an open returned against the object the walk found. A
    /// call that named a descriptor names it by the kernel's name already. Any other call names no
    /// object the kernel vouched for, so its record is operational unless the adapter certifies
    /// that its tool keeps paths stable.
    fn verify(&mut self, question: &Question, trail: &Trail) -> Result<(), Refusal> {
        if question.path.as_os_str().is_empty() && matches!(question.base, Base::Descriptor(_)) {
            return Ok(());
        }
        if let (Act::Open, Outcome::Ok, Some(kernel)) =
            (question.act, &question.outcome, &question.kernel)
        {
            return match (kernel, &trail.end) {
                (Kernel::Path(path), Ending::Found { spot, .. })
                    if changes::normal(path) == spot.path =>
                {
                    Ok(())
                }
                _ => Err(Refusal::KernelName {
                    order: question.order,
                    call: question.call,
                    path: trail.end.path().to_owned(),
                    kernel: kernel_name(kernel),
                }),
            };
        }
        self.unproved();
        Ok(())
    }

    fn unproved(&mut self) {
        if !self.certified.stable_paths {
            self.collect.reason(NO_KERNEL_NAME);
        }
    }
}

fn check_names(names: &[std::path::PathBuf]) -> Result<(), Refusal> {
    if let Some(path) = names.iter().find(|path| fastgate_tree::forbidden(path)) {
        Err(Refusal::Forbidden { path: path.clone() })
    } else {
        Ok(())
    }
}

fn last_link(follow: Follow) -> LastLink {
    match follow {
        Follow::Follow => LastLink::Follow,
        Follow::NoFollow => LastLink::Stop,
    }
}

pub(crate) fn present(stamp: Stamp, link: Option<Vec<u8>>) -> Seen {
    Seen::Present(Present::new(stamp, link))
}

fn refuse_change(question: &Question, path: &Path) -> Refusal {
    Refusal::Changed {
        order: question.order,
        call: question.call,
        path: path.to_owned(),
    }
}

fn miss_of(question: &Question, trail: &Trail, found: Found, miss: Miss) -> Refusal {
    let order = question.order;
    let call = question.call;
    let path = trail.end.path().to_owned();
    match miss {
        Miss::Mismatch => Refusal::Mismatch {
            order,
            call,
            path,
            logged: match &question.outcome {
                Outcome::Ok => "success".to_owned(),
                Outcome::Error(name) => name.clone(),
            },
            walked: found.describe(),
        },
        Miss::Undecided => Refusal::Undecided {
            order,
            call,
            path,
            errno: question.outcome.errno().unwrap_or_default().to_owned(),
        },
        Miss::Unanswered => Refusal::Unanswered { order, call, path },
    }
}

fn kernel_name(kernel: &Kernel) -> String {
    match kernel {
        Kernel::Path(path) => path.display().to_string(),
        Kernel::Deleted(path) => format!("{} (deleted)", path.display()),
        Kernel::Object(object) => object.clone(),
        Kernel::FileSystem { .. } => "filesystem reply".to_owned(),
    }
}
