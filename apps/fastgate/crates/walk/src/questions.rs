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
pub(crate) mod directory_anchor;
mod exec;
mod filesystem;
mod host;
pub(crate) mod lease_ancestor;
mod listing;
mod outcome;
mod output;
mod private_scratch;

use crate::live::{Ending, Live, Spot, Step, Trail, errno_name};
use crate::producer_exec::BoundExec;
use crate::walked::{Collect, Present, Seen};
use crate::{Certified, NO_KERNEL_NAME, Refusal};
use changes::{Changes, Role};
use fastgate_answer::{Kind, LastLink, Stamp, shared_temp_path};
use fastgate_observe::{Act, Base, Follow, Kernel, Outcome, Question, QuestionLog};
use fastgate_tree::{Ask, Label};
use outcome::{Found, Miss};
use private_scratch::Scratch;
use rustix::io::Errno;
use std::path::Path;

pub(crate) struct Walker<'w, 'r> {
    live: &'w mut Live,
    collect: &'w mut Collect<'r>,
    changes: Changes,
    certified: Certified,
    go_cpu: exec::GoCpuProbes,
    cargo: Option<cargo::Outputs>,
    private_scratch: Option<&'w Path>,
    payload: Option<BoundExec<'w>>,
    log: Option<&'w QuestionLog>,
}

/// Walks every call of `log` and the folders of the run's outputs.
pub(crate) fn walk(
    log: &QuestionLog,
    live: &mut Live,
    collect: &mut Collect,
    certified: Certified,
    cargo: bool,
    capture_scratch_outputs: bool,
    payload: Option<BoundExec<'_>>,
) -> Result<(), Refusal> {
    if log.root() != collect.roots().checkout() {
        let log = log.root().to_owned();
        return Err(Refusal::OtherCheckout { log });
    }
    let changes = Changes::of(log);
    let private_scratch = log.private_scratch();
    for name in changes.made() {
        if private_scratch.is_none_or(|root| !name.starts_with(root)) {
            collect.made(name);
        }
    }
    let cargo = cargo.then(|| cargo::Outputs::of(log, collect.roots()));
    let mut walker = Walker {
        live,
        collect,
        changes,
        certified,
        go_cpu: exec::GoCpuProbes::of(log),
        cargo,
        private_scratch,
        payload,
        log: Some(log),
    };
    if let Some(scratch) = Scratch::of(log) {
        return walker.walk_private(log, scratch, capture_scratch_outputs);
    }
    let questions = log.questions();
    for (index, question) in questions.iter().enumerate() {
        if !walker.go_cpu.is_resource_open(question.order) {
            walker.question(question, changes::role(questions, index), true)?;
        }
    }
    for output in log.outputs() {
        walker.folder_of(output)?;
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
        cargo: None,
        private_scratch: None,
        payload: None,
        log: None,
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
    fn question(&mut self, question: &Question, role: Role, direct: bool) -> Result<(), Refusal> {
        let names = changes::names(question);
        check_names(&names)?;
        let path = changes::spelled(question);
        if let Some(payload) = self.payload.filter(|payload| payload.applies(question)) {
            return self.produced_exec(question, &path, payload);
        }
        if question.act == Act::FileSystem
            && let Some(Kernel::FileSystem { magic, flags }) = &question.kernel
        {
            return self.filesystem(question, &path, *magic, *flags);
        }
        if fastgate_tree::host_pseudo_path(&path) {
            return self.host(question, &path);
        }
        if let [spelled, kernel] = names.as_slice()
            && question.act == Act::Open
            && question.outcome.is_ok()
            && spelled == kernel
            && (self.cargo.is_none() || !self.collect.roots().in_artifacts(kernel))
            && self.changes.own(kernel, question.order, false)
        {
            Self::refuse_fifo(
                question,
                &self.live.resolve(kernel, last_link(question.follow))?.end,
            )?;
            return Ok(());
        }
        if self.own_cargo_read(question, role, &path)? {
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
            Role::Asks => self.ask(question, false, direct),
            Role::Writes => self.ask(question, true, direct),
            Role::Makes => self.folder_of(question),
            Role::Changes => Err(refuse_change(question, &names[0])),
        }
    }

    fn produced_exec(
        &mut self,
        question: &Question,
        path: &Path,
        payload: BoundExec<'_>,
    ) -> Result<(), Refusal> {
        let trail = self.live.resolve(path, LastLink::Stop)?;
        self.require_ordinary_trail(&trail)?;
        let plain = trail
            .steps
            .iter()
            .all(|step| !matches!(step, Step::Link { .. }));
        match trail.end {
            Ending::Found { spot, stamp } if plain && spot.path == path => {
                payload.verify(stamp)?;
                exec::interpreters(self, &spot, stamp)
            }
            _ => Err(Refusal::Unanswered {
                order: question.order,
                call: question.call,
                path: path.to_owned(),
            }),
        }
    }

    fn own_cargo_read(
        &mut self,
        question: &Question,
        role: Role,
        path: &Path,
    ) -> Result<bool, Refusal> {
        if role != Role::Asks
            || question.act != Act::Open
            || !question.outcome.is_ok()
            || question.flag("O_PATH")
            || question.flag("O_DIRECTORY")
            || !matches!(&question.kernel, Some(Kernel::Path(actual)) if actual == path)
            || !self
                .cargo
                .as_ref()
                .is_some_and(|cargo| cargo.owns(path, question))
        {
            return Ok(false);
        }
        let trail = self.live.resolve(path, last_link(question.follow))?;
        Self::refuse_fifo(question, &trail.end)?;
        if let Ending::Found { spot, stamp } = &trail.end
            && spot.path == path
            && stamp.kind() == Kind::File
            && stamp.links() == 1
        {
            self.collect.generated(path, *stamp);
            return Ok(true);
        }
        Ok(false)
    }

    fn prior_scratch_input(&self, question: &Question, role: Role, path: &Path) -> bool {
        self.cargo.as_ref().map_or(role != Role::Makes, |cargo| {
            role == Role::Writes
                && !cargo::makes_bytes(question, path)
                && !cargo.owns(path, question)
        })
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
        self.require_ordinary_trail(&trail)?;
        // A current alias, or a missing ancestor, cannot establish either where the call
        // wrote or which artifact produced its inputs.
        Ok(trail.end.path() == names[0])
    }

    fn ask(&mut self, question: &Question, writes: bool, direct: bool) -> Result<(), Refusal> {
        let last = last_link(question.follow);
        let trail = self.live.resolve(&changes::spelled(question), last)?;
        Self::refuse_fifo(question, &trail.end)?;
        let device = self.kernel_device(question, &trail)?;
        if writes && device != Some(fastgate_answer::KernelDevice::Null) {
            return Err(refuse_change(question, trail.end.path()));
        }
        self.steps(&trail)?;
        let (label, found) = self.end(&trail)?;
        let mut ask = if let Some(ask) = self.directory_anchor(question, &trail)? {
            ask
        } else if let Some(ask) = self.lease_ancestor(question, &trail, direct)? {
            ask
        } else {
            self.ordinary_ask(question, &trail, found, device.is_some())?
        };
        if ask == Ask::ENTER
            && (shared_temp_path(trail.end.path()) || self.is_lease_ancestor(trail.end.path()))
        {
            // A terminal chdir is not merely a hop on the way to another input.
            ask |= Ask::EXISTS;
        }
        self.collect.ask(&label, ask)?;
        if matches!(found, Found::Object(Kind::File))
            && self.collect.roots().in_artifacts(trail.end.path())
            && (self.cargo.is_none() || ask.intersects(Ask::READ | Ask::EXEC))
        {
            self.collect.scratch_input(trail.end.path());
        }
        self.follow_up(question, &trail, &label, ask)?;
        self.verify(question, &trail)
    }

    fn ordinary_ask(
        &mut self,
        question: &Question,
        trail: &Trail,
        found: Found,
        kernel_device: bool,
    ) -> Result<Ask, Refusal> {
        match self.access(question, trail, found)? {
            Some(ask) => Ok(ask),
            None => outcome::ask(question, found, kernel_device)
                .map_err(|miss| miss_of(question, trail, found, miss)),
        }
    }

    fn kernel_device(
        &self,
        question: &Question,
        trail: &Trail,
    ) -> Result<Option<fastgate_answer::KernelDevice>, Refusal> {
        let Ending::Found { spot, stamp } = &trail.end else {
            return Ok(None);
        };
        if question.act != Act::Open || !question.outcome.is_ok() {
            return Ok(None);
        }
        let unsupported = || Refusal::Unanswered {
            order: question.order,
            call: question.call,
            path: spot.path.clone(),
        };
        if spot.path == Path::new("/dev/tty") {
            return Err(unsupported());
        }
        let device = self.live.kernel_device(spot, *stamp)?;
        if device.is_some() && question.kernel.is_none() {
            return Err(unsupported());
        }
        Ok(device)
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
        self.require_ordinary_trail(trail)?;
        self.observe_steps(&trail.steps)
    }

    fn observe_steps(&mut self, steps: &[Step]) -> Result<(), Refusal> {
        for step in steps {
            match step {
                Step::Enter { spot, stamp } => {
                    let label = self.collect.observe(spot, present(*stamp, None))?;
                    if stamp.kind() != Kind::Directory {
                        self.collect.ask(&label, Ask::EXISTS)?;
                    } else if !self.collect.roots().above_checkout(&spot.path) {
                        self.collect.ask(&label, Ask::ENTER)?;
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

    fn require_ordinary_trail(&self, trail: &Trail) -> Result<(), Refusal> {
        let (Some(log), Some(root)) = (self.log, self.private_scratch) else {
            return Ok(());
        };
        let boundary = private_scratch::boundary(log, root);
        let mut paths = trail
            .steps
            .iter()
            .map(|step| match step {
                Step::Enter { spot, .. } | Step::Link { spot, .. } => spot.path.as_path(),
            })
            .chain(std::iter::once(trail.end.path()));
        if let Some(path) = paths.find(|path| path.starts_with(boundary)) {
            return Err(Refusal::Unanswerable {
                label: path.to_string_lossy().into_owned(),
                field: "unproved route into private scratch",
            });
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
                self.keep_parent_namespace(&spot.path)?;
                let seen = match *errno {
                    Errno::NOENT => Seen::Absent,
                    errno => Seen::Denied(errno.raw_os_error()),
                };
                let label = self.collect.observe(spot, seen)?;
                Ok((label, Found::Error(errno_name(*errno))))
            }
        }
    }

    fn keep_parent_namespace(&mut self, missing: &Path) -> Result<(), Refusal> {
        let Some(parent) = missing.parent() else {
            return Ok(());
        };
        let roots = self.collect.roots();
        if self.is_lease_ancestor(parent)
            || shared_temp_path(parent) && !roots.above_checkout(parent)
        {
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
