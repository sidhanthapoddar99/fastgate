//! The launcher is the
//! first program in a run's scope, and its command's parent for the run's whole life. It refuses
//! after a cancel, starts the command, and writes what came of it to its acknowledgement. While
//! the command runs it watches the floor and the cancel mark, and ends the run's whole tree when
//! either asks, or when it is sent SIGTERM, SIGINT or SIGHUP: SIGTERM, then SIGKILL after the
//! grace. Once the command exits, what it left in the run's slice gets the grace to end, then is
//! ended. So a run is watched and ended even when the program that started it is gone.
//!
//! The acknowledgement is one line per event: `started <pid> <start>`, `cancelled` or
//! `failed <why>` first; then `retired <why>` when the floor broke, `trouble <why>` when the tree
//! could not be read or signalled, `left <n>` for processes ended after the command exited, and
//! last `end <wait status>`. A missing `end` means the command's end is not known.

use super::ack::{AckFile, StartNote, StartNotes, started_line};
use super::handoff::{ExecProof, Handoff, LeaseUnit, Payload, Pending};

use super::temp::{self, Owner, QueueFolder, TempRun};
use super::{StartTimers, StartWindow, Watch, ack_name};
use crate::machine::procs;
use crate::machine::units::group::reaper::Reaper;
use crate::scope::{HeldUnit, MemoryHigh, Slice};
use crate::store::{Admission, AttachedTree, LaunchMove, LaunchRecord, Store, reservation::Move};
use fastgate_base::RunId;
use fastgate_base::deadline::MonotonicDeadline;
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_exec::isolation::host::COPIES_SHARE_GRANT;
use fastgate_exec::process::placing::placing_until;
use fastgate_schedule::model::{Registration, TempLimits};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub(super) const GATE_MEMORY_HIGH: &str = "--gate-memory-high";
pub(super) const WRITE_CAP: &str = "--write-cap";
pub(super) const SCOPE_MEMORY: &str = "--scope-memory";
/// The command, and all it starts, gives way to the other programs of the machine.
pub(super) const LOW: &str = "--low";

/// Where the run's processes are, which decides what the launcher signals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Tree {
    /// The run's slice, the cgroup folder named: every process in it but the launcher.
    Slice(PathBuf),
    /// The launcher's own process group, which it leads: a run of its own without systemd.
    Group,
    /// The command alone: a run inside an enclosing run, whose tree the enclosing run ends.
    Child,
}

impl Tree {
    fn arg(&self) -> OsString {
        match self {
            Tree::Slice(dir) => {
                let mut s = OsString::from("slice:");
                s.push(dir);
                s
            }
            Tree::Group => "group".into(),
            Tree::Child => "child".into(),
        }
    }

    /// Checks that this process is where the tree says the run's processes are: inside the
    /// slice's cgroup folder, or leading its own process group.
    fn confirm(&self) -> Result<(), String> {
        match self {
            Tree::Slice(dir) => {
                let own = crate::machine::cgroup::own().map_err(|d| d.cause.clone())?;
                match own.starts_with(dir) {
                    true => Ok(()),
                    false => Err(format!(
                        "the launcher runs in {}, not in the run's slice {}",
                        own.display(),
                        dir.display()
                    )),
                }
            }
            Tree::Group => crate::machine::procs::lead_own_group(),
            Tree::Child => Ok(()),
        }
    }

    fn parse(arg: &std::ffi::OsStr) -> Option<Self> {
        match arg.to_str()? {
            "group" => Some(Tree::Group),
            "child" => Some(Tree::Child),
            other => {
                let dir = Path::new(other.strip_prefix("slice:")?);
                dir.is_absolute().then(|| Tree::Slice(dir.to_path_buf()))
            }
        }
    }
}

/// The launcher's arguments after its program: what [`launcher`] reads.
pub(super) fn args(
    ack: &Path,
    cancel: &Path,
    watch: Option<&Watch>,
    slice: Option<&Path>,
    own_group: bool,
    registration: Registration,
    startup: StartTimers,
) -> Vec<OsString> {
    let tree = match (slice, own_group) {
        (Some(dir), _) => Tree::Slice(dir.to_path_buf()),
        (None, true) => Tree::Group,
        (None, false) => Tree::Child,
    };
    vec![
        ack.as_os_str().to_owned(),
        cancel.as_os_str().to_owned(),
        watch.map_or(0, |w| w.floor).to_string().into(),
        watch.map_or_else(|| "-".into(), |w| w.meminfo.clone().into_os_string()),
        tree.arg(),
        match registration.ledger_root {
            Some(root) => format!("{}@{root}", registration.seq),
            None => registration.seq.to_string(),
        }
        .into(),
        match startup.memory {
            StartWindow::No => "-".into(),
            StartWindow::Until(cap) => stamp(cap).into(),
            StartWindow::Unlimited => "+".into(),
        },
        stamp(startup.opening).into(),
    ]
}

/// A parsed call.
#[derive(Clone)]
pub(super) struct Call {
    pub(super) ack: PathBuf,
    pub(super) cancel: PathBuf,
    pub(super) registration: Registration,
    pub(super) watch: Option<Watch>,
    pub(super) tree: Tree,
    startup: StartTimers,
    options: Options,
    executable: Vec<OsString>,
    command: Vec<OsString>,
}

impl Call {
    pub(super) fn parse(args: &[OsString]) -> Option<Self> {
        let (options, args) = Options::parse(args)?;
        let [
            ack,
            cancel,
            floor,
            meminfo,
            tree,
            seq,
            wait,
            opening,
            width,
            rest @ ..,
        ] = args
        else {
            return None;
        };
        let width: usize = width.to_str()?.parse().ok()?;
        let (executable, rest) = rest.split_at_checked(width)?;
        let [sep, command @ ..] = rest else {
            return None;
        };
        if sep != "--" || command.is_empty() || executable.is_empty() {
            return None;
        }
        let floor: u64 = floor.to_str()?.parse().ok()?;
        let ack = PathBuf::from(ack);
        let (run, _) = ack_name(&ack).split_once('+')?;
        let (seq, root) = match seq.to_str()?.split_once('@') {
            Some((seq, root)) => (seq, Some(root.to_owned())),
            None => (seq.to_str()?, None),
        };
        let registration = Registration {
            run: RunId::new(run).ok()?,
            seq: seq.parse().ok()?,
            ledger_root: root,
        };
        let tree = Tree::parse(tree)?;
        if options.write_cap.is_some() && tree == Tree::Child {
            return None;
        }
        let memory = start_wait(wait.to_str()?)?;
        if options.memory_high == MemoryHigh::Gate && !matches!(tree, Tree::Slice(_)) {
            return None;
        }
        Some(Self {
            ack,
            cancel: cancel.into(),
            registration,
            watch: (meminfo != "-").then(|| Watch {
                floor,
                meminfo: meminfo.into(),
            }),
            tree,
            startup: StartTimers {
                opening: read_stamp(opening.to_str()?)?,
                memory,
            },
            options,
            executable: executable.to_vec(),
            command: command.to_vec(),
        })
    }
}

impl Call {
    /// Enters the scope of a run that has a slice of its own.
    fn enter_scope(&self) -> Result<(), String> {
        let Tree::Slice(dir) = &self.tree else {
            return Ok(());
        };
        let slice = Slice::from_dir(dir).ok_or("invalid launch slice")?;
        let end = self
            .startup
            .opening
            .advisory(|| {})
            .ok_or("the launch had no time left")?;
        // The last quarter is for saying why, because the acknowledgement has the same cutoff.
        let now = Instant::now();
        let end = now + end.saturating_duration_since(now) * 3 / 4;
        let (ack, registration) = (self.ack.clone(), self.registration.clone());
        let enter = || slice.enter_scope(ack_name(&self.ack), self.options.scope_memory, end);
        placing_until(move || cancelled(&ack, &registration), enter)
    }
}

#[derive(Clone)]
struct Options {
    foreground: Option<String>,
    memory_high: MemoryHigh,
    /// The memory limit of the launcher's scope.
    scope_memory: Option<u64>,
    write_cap: Option<u64>,
    low: bool,
}

impl Options {
    fn parse(args: &[OsString]) -> Option<(Self, &[OsString])> {
        let (foreground, args) = match args {
            [flag, name, rest @ ..] if flag == super::handoff::FOREGROUND => {
                (Some(name.to_str()?.to_owned()), rest)
            }
            args => (None, args),
        };
        let (memory_high, args) = match args {
            [flag, rest @ ..] if flag == GATE_MEMORY_HIGH => (MemoryHigh::Gate, rest),
            _ => (MemoryHigh::Unlimited, args),
        };
        let (scope_memory, args) = Self::bytes(args, SCOPE_MEMORY)?;
        let (write_cap, args) = Self::bytes(args, WRITE_CAP)?;
        let (low, args) = match args {
            [flag, rest @ ..] if flag == LOW => (true, rest),
            _ => (false, args),
        };
        Some((
            Self {
                foreground,
                memory_high,
                scope_memory,
                write_cap,
                low,
            },
            args,
        ))
    }

    /// The amount after `flag` when `args` start with it, and the arguments after both.
    fn bytes<'a>(args: &'a [OsString], flag: &str) -> Option<(Option<u64>, &'a [OsString])> {
        Some(match args {
            [name, bytes, rest @ ..] if name == flag => (Some(bytes.to_str()?.parse().ok()?), rest),
            _ => (None, args),
        })
    }
}

fn start_wait(arg: &str) -> Option<StartWindow> {
    Some(match arg {
        "-" => StartWindow::No,
        "+" => StartWindow::Unlimited,
        cap => StartWindow::Until(read_stamp(cap)?),
    })
}

fn stamp(at: MonotonicDeadline) -> String {
    let at = at.stamp();
    format!("{}:{}", at.as_secs(), at.subsec_nanos())
}

fn read_stamp(encoded: &str) -> Option<MonotonicDeadline> {
    let (seconds, nanos) = encoded.split_once(':')?;
    let nanos = nanos.parse().ok()?;
    if nanos >= 1_000_000_000 {
        return None;
    }
    Some(MonotonicDeadline::from_stamp(Duration::new(
        seconds.parse().ok()?,
        nanos,
    )))
}

/// Whether the queue of the acknowledgement `ack` holds a request to end this run.
fn cancelled(ack: &Path, registration: &Registration) -> bool {
    let store = ack.parent().and_then(Path::parent).map(Store::for_launcher);
    store.is_some_and(|store| {
        store
            .and_then(|store| store.cancelled(registration))
            .unwrap_or(false)
    })
}

/// `fastgate __launch …`: runs the command under watch and returns the launcher's exit: the
/// command's code, or 128 plus the signal that ended it; 3 after a cancel, or when it cannot write
/// its acknowledgement or watch; 2 for a malformed call; 127 when the command cannot be started.
pub fn launcher(args: &[OsString]) -> i32 {
    if let Some((entry, rest)) = args.split_first()
        && entry == super::handoff::PAYLOAD
    {
        return super::handoff::run(rest);
    }
    let Some(call) = Call::parse(args) else {
        return 2;
    };
    // Before anything else, so whatever this process starts or allocates is the run's.
    let placed = call.enter_scope();
    // Caught, so a SIGTERM sent to the run's tree reaches the launcher as a request to end it. The
    // command starts with every signal at its default, because a caught signal is reset by exec.
    let asked = Arc::new(AtomicBool::new(false));
    let at_once = Arc::new(AtomicBool::new(false));
    // Caught for the whole life of the launcher, so never released.
    let caught = crate::machine::interrupt::on_stop(&asked, &mut Vec::new())
        .and_then(|()| crate::machine::interrupt::on_user_signal(&at_once, &mut Vec::new()));
    if caught.is_err() {
        return 3;
    }
    let Ok(mut ack) = fastgate_base::bounded_io::within_cutoff(Some(call.startup.opening), || {
        AckFile::claim(&call.ack, call.registration.seq, None)
    }) else {
        return 3;
    };
    if let Err(why) = placed {
        let line = match cancelled(&call.ack, &call.registration) {
            true => "cancelled".to_owned(),
            false => format!("failed {why}"),
        };
        let _ = ack.line(&line);
        return 3;
    }
    let Some(root) = call.ack.parent().and_then(Path::parent) else {
        return 3;
    };
    let store = match Store::for_launcher(root) {
        Ok(store) => store,
        Err(d) => {
            let _ = ack.line(&format!("failed {}", d.cause));
            return 3;
        }
    };
    let folder = if call.tree == Tree::Child || !temp::AVAILABLE {
        None
    } else {
        let queue = store.root_id();
        let opened = QueueFolder::open(queue);
        match opened.and_then(|f| temp::sweep(f.path()).map(|()| f)) {
            Ok(folder) => Some(folder),
            Err(e) => {
                let _ = ack.line(&format!(
                    "failed private RAM temporary space is unavailable: {e}"
                ));
                return 3;
            }
        }
    };
    // The handoff registers its direct child with the process reaper. Only adopted
    // descendants are reaped here while the supervisor waits for the payload.
    let _reaper = if call.tree == Tree::Child {
        None
    } else {
        match Reaper::start() {
            Ok(reaper) => Some(reaper),
            Err(why) => {
                let _ = ack.line(&format!("failed {why}"));
                return 3;
            }
        }
    };
    let Attached {
        mut child,
        proof,
        resources,
        owner,
        handoff_wait,
    } = match call.start(&store, &asked, folder, &mut ack) {
        Ok(Some(attached)) => attached,
        Ok(None) => {
            let _ = ack.line("cancelled");
            return 3;
        }
        Err(why) => {
            let _ = ack.line(&format!("failed {why}"));
            return 3;
        }
    };
    match proof.confirm() {
        Ok(true) => {}
        Ok(false) => {
            super::handoff::stop(child);
            let _ = ack.line("failed the payload executable could not be started");
            return 3;
        }
        Err(why) => {
            super::handoff::stop(child);
            let _ = ack.line("unknown");
            let _ = ack.line(&format!(
                "trouble the payload exec could not be confirmed: {why}"
            ));
            return 3;
        }
    }
    let pid = child.id();
    let started = procs::start_of(pid)
        .ok_or_else(|| "the spawned command's identity could not be recorded".to_owned())
        .and_then(|birth| {
            call.record_reservation_started(&store)
                .map(|()| started_line(pid, birth, resources.scope_invocation()))
                .map_err(|d| d.cause)
        });
    let line = started.as_deref().unwrap_or("unknown");
    let written = ack.line(line).and_then(|()| {
        if started.is_ok()
            && let Some(wait) = handoff_wait
        {
            ack.line(&format!("handoff-wait {}", serde_json::to_string(&wait)?))?;
        }
        Ok(())
    });
    let trouble = started
        .err()
        .or_else(|| written.err().map(|e| e.to_string()));
    super::supervise::run(
        &call,
        &store,
        &mut child,
        &mut ack,
        [&asked, &at_once],
        resources,
        owner,
        trouble,
    )
}

struct Attached {
    child: Payload,
    proof: ExecProof,
    resources: Resources,
    owner: Option<super::handoff::OwnerLife>,
    handoff_wait: Option<super::HandoffWait>,
}

pub(super) struct Resources {
    pub(super) temp: Option<TempRun>,
    /// The queue's folder that `temp` lies in, let go after it.
    pub(super) folder: Option<QueueFolder>,
    pub(super) units: Option<[HeldUnit; 2]>,
    pub(super) cap_baseline: [Option<crate::scope::CapBaseline>; 2],
    pub(super) scope_owner: crate::scope::SliceOwnership,
    pub(super) write_cap: Option<super::write_cap::Meter>,
    /// The ledger of a group unit's members, begun before the payload was let start.
    pub(super) witness: Option<crate::machine::witness::GroupWitness>,
    /// The run's unit, where the launcher makes it itself before the payload starts.
    pub(super) unit: Option<LeaseUnit>,
}

impl Resources {
    /// The launcher scope's activation, which systemd keeps a result for after the scope ends.
    fn scope_invocation(&self) -> Option<&str> {
        self.units
            .as_ref()
            .and_then(|[_, scope]| scope.invocation())
    }
}

impl Call {
    /// Recheck cancellation, ownership and RAM under one lock on each poll. Keep that
    /// transaction through spawn only once memory allows the command to start.
    fn start(
        &self,
        store: &Store,
        asked: &Arc<AtomicBool>,
        folder: Option<QueueFolder>,
        ack: &mut AckFile,
    ) -> Result<Option<Attached>, String> {
        let opening = self.startup.opening_deadline().map_err(|d| d.cause)?;
        let deadline = self.startup.memory.deadline().map_err(|d| d.cause)?;
        let prepared = fastgate_base::bounded_io::within_cutoff(Some(self.startup.opening), || {
            self.prepare(store, asked, folder, opening)
        });
        let Some(mut resources) = prepared.map_err(|why| timed_why(Some(opening), why))? else {
            return Ok(None);
        };
        if asked.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let (child, pending) = self.spawn_gate(&mut resources, Some(opening))?;
        let mut notes = StartNotes::new(ack, &self.ack);
        let grant = fastgate_base::bounded_io::within_cutoff(self.startup.memory.cutoff(), || {
            self.grant(
                store,
                asked,
                &mut notes,
                pending,
                deadline,
                &resources.scope_owner,
            )
        });
        match grant {
            Ok(Some((proof, owner))) => Ok(Some(Attached {
                child,
                proof,
                resources,
                owner,
                handoff_wait: notes.handoff_wait(),
            })),
            outcome => {
                super::handoff::stop(child);
                outcome.map(|_| None)
            }
        }
    }

    fn prepare(
        &self,
        store: &Store,
        asked: &AtomicBool,
        folder: Option<QueueFolder>,
        opening: Instant,
    ) -> Result<Option<Resources>, String> {
        let a = store
            .admission_for_start(Some(opening))
            .map_err(|d| d.cause)?;
        let Some(record) = self.start_registration(store, asked).map_err(|d| d.cause)? else {
            return Ok(None);
        };
        let owner = self.prepare_owned(store, &record)?;
        a.release().map_err(|e| e.to_string())?;
        self.prepare_resources(store, asked, record, owner, folder, opening)
    }

    fn prepare_resources(
        &self,
        store: &Store,
        asked: &AtomicBool,
        record: LaunchRecord,
        owner: Option<(Owner, TempLimits)>,
        folder: Option<QueueFolder>,
        opening: Instant,
    ) -> Result<Option<Resources>, String> {
        let temp = match (owner, &folder) {
            (None, None) => None,
            // No RAM-backed temporary space exists here, so the run has none to own.
            (Some(_), None) if !temp::AVAILABLE => None,
            (Some((owner, limits)), Some(folder)) => Some(
                TempRun::start(folder.path(), self.registration.clone(), owner, limits).map_err(
                    |e| format!("private RAM temporary space could not be claimed: {e}"),
                )?,
            ),
            _ => return Err("private RAM temporary space was not prepared".into()),
        };
        let (units, scope_owner) = match &self.tree {
            Tree::Slice(dir) => {
                let slice = Slice::from_dir(dir).ok_or("invalid launch slice")?;
                let Some((owner, units)) = slice.hold_launcher_units(
                    &record.slice_ownership,
                    self.options.memory_high,
                    opening,
                    || {
                        if asked.load(Ordering::Relaxed) {
                            return Ok(true);
                        }
                        store.cancelled(&self.registration).map_err(|d| d.cause)
                    },
                )?
                else {
                    return Ok(None);
                };
                (Some(units), owner)
            }
            _ => (None, crate::scope::SliceOwnership::Unverified),
        };
        let cap_baseline = units.as_ref().map_or([None; 2], |units| {
            std::array::from_fn(|i| units[i].cap_baseline())
        });
        let write_cap = self
            .options
            .write_cap
            .map(|cap| super::write_cap::Meter::start(cap, units.as_ref().map(|[slice, _]| slice)))
            .transpose()?;
        let unit = match self.tree {
            Tree::Group => {
                crate::machine::handoff::lease_unit(|| self.lease_ask(store, &record), opening)?
            }
            Tree::Slice(_) | Tree::Child => None,
        };
        Ok(Some(Resources {
            write_cap,
            temp,
            folder,
            units,
            cap_baseline,
            scope_owner,
            witness: None,
            unit,
        }))
    }

    /// What the run's unit is asked for, read from the run's lease and its launch record.
    fn lease_ask(
        &self,
        store: &Store,
        record: &LaunchRecord,
    ) -> Result<crate::machine::units::LeaseAsk, String> {
        let lease = store
            .read_lease(&store.lease_path(&self.registration.run))
            .map_err(|d| d.cause)?
            .filter(|lease| lease.ticket.registration() == self.registration)
            .ok_or("the launch lease disappeared")?;
        let memory = record.runner_memory(&lease).map_err(|d| d.cause)?;
        Ok(crate::machine::units::LeaseAsk {
            registration: format!("{}.{}", self.registration.run, self.registration.seq),
            memory,
            class: super::cpu_class(lease.ticket.who.class, self.options.low),
        })
    }

    fn grant(
        &self,
        store: &Store,
        asked: &Arc<AtomicBool>,
        notes: &mut StartNotes<'_>,
        pending: Pending,
        deadline: Option<Instant>,
        scope_owner: &crate::scope::SliceOwnership,
    ) -> Result<Option<(ExecProof, Option<super::handoff::OwnerLife>)>, String> {
        let wait = self.startup.memory != StartWindow::No;
        let check = super::check_start(deadline, wait, |deadline| {
            let result = self.check_start(store, asked, deadline, scope_owner, notes);
            if wait
                && let Err(d) = &result
                && d.code.id == code::WOULD_WAIT.id
            {
                notes.blocked(&d.cause)?;
            }
            result
        });
        let Some(a) = check.map_err(|d| d.cause)? else {
            return Ok(None);
        };
        super::check_time(deadline, None).map_err(|d| d.cause)?;
        if asked.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let owner = match &self.options.foreground {
            Some(foreground) => match super::handoff::foreground_permits(foreground, deadline)
                .map_err(|err| err.to_string())?
            {
                Some(owner) => Some(owner),
                None => return Ok(None),
            },
            None => None,
        };
        let owner = super::handoff::OwnerLife::with_test_owner(owner)?;
        super::check_time(deadline, None).map_err(|d| d.cause)?;
        if asked.load(Ordering::Relaxed) {
            return Ok(None);
        }
        // The final authorization byte and the memory/cancel decision share admission.
        if self.tree != Tree::Child {
            store
                .move_reservation(&a, &self.registration, Move::Authorize, deadline)
                .map_err(|d| d.cause)?;
        }
        super::check_time(deadline, None).map_err(|d| d.cause)?;
        if asked.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let proof = pending.authorize().map_err(|e| e.to_string())?;
        a.release().map_err(|e| e.to_string())?;
        Ok(Some((proof, owner)))
    }

    pub(super) fn check_start(
        &self,
        store: &Store,
        asked: &AtomicBool,
        deadline: Option<Instant>,
        scope_owner: &crate::scope::SliceOwnership,
        notes: &mut StartNotes<'_>,
    ) -> fastgate_diag::Result<Option<Admission>> {
        // Probe outside admission on each attempt. The post-attach check refreshes memory
        // while keeping the same bounded disk evidence under this authorization lock.
        // Only a run that starts is held back by a disk, and a command inside one is not, unless the
        // disk is full.
        let disk = match self.tree {
            Tree::Child => {
                store.disks_have_room(&self.registration)?;
                crate::disk::ProbeSet::default()
            }
            _ => store.disk_observation(&self.registration)?,
        };
        let Some(previous) = self.start_registration(store, asked)? else {
            return Ok(None);
        };
        let end = super::start_write_deadline(deadline);
        let launch = self.stage_attachment(store, &previous, scope_owner, end)?;
        let a = store.admission_for_start(deadline)?;
        let Some(record) = self.start_registration(store, asked)? else {
            return Ok(None);
        };
        // A command inside a run goes by the run's own record, which changes whenever the run grows.
        // What such a command needs of it is checked below, under the lock.
        if self.tree != Tree::Child && record != previous {
            return Err(start_fault(
                "the launch changed before authorization".into(),
            ));
        }
        let inherited_watch = self.inherited_watch(store, &record).map_err(start_fault)?;
        let read = |a: &Admission| {
            if let Some(watch) = &inherited_watch {
                return store.resources_allow_start(&self.registration, watch, true);
            }
            if let Some(watch) = &self.watch {
                let selection = store.assess_handoff(&self.registration, watch, &disk)?;
                if let Some(event) = selection.event {
                    store.move_reservation(a, &self.registration, event, deadline)?;
                }
                if let Some(wait) = selection.wait {
                    return Err(wait);
                }
            }
            Ok(())
        };
        read(&a)?;
        notes.publish(StartNote::Authorizing)?;
        if launch.is_none() {
            return Ok(Some(a));
        }

        let current = store.registered_launch(&self.registration)?;
        let launch = if current != previous {
            self.stage_attachment(store, &current, scope_owner, end)?
        } else {
            launch
        };
        let launch = launch
            .map(|file| store.commit_launch(&a, &self.registration, &current, file))
            .transpose()?;
        super::unlock_start(a, store)?;
        after_attachment(
            || {
                if let Some(record) = &launch {
                    record.sync()?;
                }
                let a = store.admission_for_start(deadline)?;
                if self.start_registration(store, asked)?.is_none() {
                    return Ok(None);
                }
                if launch.is_some() && matches!(&self.tree, Tree::Slice(_)) {
                    store.confirm_monitor(&a, ack_name(&self.ack))?;
                }
                Ok(Some(a))
            },
            read,
        )
    }

    fn record_reservation_started(&self, store: &Store) -> fastgate_diag::Result<()> {
        if self.tree == Tree::Child
            || store
                .registered_launch(&self.registration)?
                .reservation
                .is_none()
        {
            return Ok(());
        }
        let a = store.admission_for_start(None)?;
        store.move_reservation(&a, &self.registration, Move::Started, None)?;
        super::unlock_start(a, store)
    }

    fn start_registration(
        &self,
        store: &Store,
        asked: &AtomicBool,
    ) -> fastgate_diag::Result<Option<LaunchRecord>> {
        store.check_pinned()?;
        let run = &self.registration.run;
        if store.cancel_path(run) != self.cancel {
            return Err(start_fault(
                "the cancel path does not belong to this registration".into(),
            ));
        }
        let record = store.registered_launch(&self.registration)?;
        if store.cancelled(&self.registration)? || asked.load(Ordering::Relaxed) {
            return Ok(None);
        }
        self.tree.confirm().map_err(start_fault)?;
        if self.tree != Tree::Child {
            self.check_starter(store, &record).map_err(start_fault)?;
        }
        Ok(Some(record))
    }

    fn inherited_watch(
        &self,
        store: &Store,
        record: &LaunchRecord,
    ) -> Result<Option<Watch>, String> {
        if self.tree != Tree::Child {
            return Ok(None);
        }
        Self::confirm_inherited(record)?;
        let parent = store
            .read_lease(&store.lease_path(&self.registration.run))
            .map_err(|d| d.cause)?
            .filter(|lease| lease.ticket.registration() == self.registration)
            .ok_or("the enclosing lease disappeared")?;
        Ok(Some(Watch::for_lease(&parent)))
    }

    fn prepare_owned(
        &self,
        store: &Store,
        record: &LaunchRecord,
    ) -> Result<Option<(Owner, TempLimits)>, String> {
        let owner = match &self.tree {
            Tree::Child => return Ok(None),
            Tree::Group => {
                let (pid, birth) = procs::this_process().map_err(|d| d.cause)?;
                Owner::Group(pid, birth)
            }
            Tree::Slice(dir) => Owner::Slice(dir.clone()),
        };
        let lease = store
            .read_lease(&store.lease_path(&self.registration.run))
            .map_err(|d| d.cause)?
            .ok_or_else(|| "the launch lease disappeared".to_owned())?;
        crate::machine::cgroup::verify_grant(&lease.ticket.bounds, lease.grant.memory)
            .map_err(|d| d.cause)?;
        let runner = record.runner_memory(&lease).map_err(|d| d.cause)?;
        let ceiling = match &self.tree {
            Tree::Slice(dir) => crate::scope::verify_memory_cap(dir, runner)?,
            // Without a slice, only a run that polices itself to `runner` can split its memory.
            _ if record.external_memory.is_some() && !COPIES_SHARE_GRANT => {
                return Err("external memory needs a verified runner slice".into());
            }
            _ => runner,
        };
        let limits = TempLimits::for_memory(runner);
        Ok(Some((
            owner,
            TempLimits {
                tmpdir: limits.tmpdir.min(ceiling),
                scratch: limits.scratch.min(ceiling),
            },
        )))
    }

    fn check_starter(&self, store: &Store, record: &LaunchRecord) -> Result<(), String> {
        let phase = crate::store::LaunchPhase::read(record);
        let owns_attachment = matches!(phase, crate::store::LaunchPhase::Started { .. })
            && procs::this_process().is_ok_and(|here| record.supervisor == Some(here));
        if !(phase.starting() || owns_attachment)
            || record.ack.as_deref() != Some(ack_name(&self.ack))
        {
            return Err("the registration does not own this launch".into());
        }
        let path = store.lease_path(&self.registration.run);
        let lease = store
            .read_lease(&path)
            .map_err(|d| d.cause)?
            .filter(|lease| lease.ticket.registration() == self.registration)
            .ok_or("the launch lease disappeared")?;
        store
            .verify_child_authorization(&lease.ticket)
            .map_err(|d| d.cause)?;
        let holder = &lease.ticket.who;
        let alive = procs::running(holder.pid, holder.pid_start)
            .map_err(|why| format!("the starter could not be verified: {why}"))?;
        if !alive || crate::store::liveness(&path) != crate::store::Liveness::Alive {
            return Err("the starter no longer holds the lease".into());
        }
        Ok(())
    }

    fn stage_attachment(
        &self,
        store: &Store,
        previous: &LaunchRecord,
        scope_owner: &crate::scope::SliceOwnership,
        deadline: Instant,
    ) -> fastgate_diag::Result<Option<crate::store::staged::Prepared>> {
        if self.tree == Tree::Child || !crate::store::LaunchPhase::read(previous).starting() {
            return Ok(None);
        }
        let record = self.attach_record(store, previous.clone(), scope_owner)?;
        store
            .stage_launch(&self.registration.run, &record, deadline)
            .map(Some)
    }

    fn attach_record(
        &self,
        store: &Store,
        mut record: LaunchRecord,
        scope_owner: &crate::scope::SliceOwnership,
    ) -> fastgate_diag::Result<LaunchRecord> {
        self.check_starter(store, &record).map_err(start_fault)?;
        let supervisor = procs::this_process()?;
        let tree = match &self.tree {
            Tree::Slice(dir) if record.slice_dir.as_ref() == Some(dir) => {
                let _owned = scope_owner.pin(dir).map_err(start_fault)?;
                AttachedTree::Slice(scope_owner.clone())
            }
            Tree::Group if record.slice_dir.is_none() => {
                match crate::machine::handoff::own_unit() {
                    Some(unit) => AttachedTree::Unit(unit),
                    None => AttachedTree::Group,
                }
            }
            _ => return Err(start_fault("the launch record names another tree".into())),
        };
        // Publish the verified tree before the gated child can start its command.
        record
            .advance(LaunchMove::Attach { supervisor, tree })
            .map_err(|fault| start_fault(fault.to_string()))?;
        Ok(record)
    }

    /// Starts the payload's gate, which holds the payload until it is authorized. For a group
    /// unit, the witness is begun once the gate runs and before it can be authorized, so the
    /// group is tied to the run by a ledger before any of the payload runs.
    fn spawn_gate(
        &self,
        resources: &mut Resources,
        deadline: Option<Instant>,
    ) -> Result<(Payload, Pending), String> {
        super::check_time(deadline, None).map_err(|d| d.cause)?;
        let handoff = Handoff::prepare(&self.ack, resources.unit.clone(), self.options.low)
            .map_err(|e| e.to_string())?;
        let mut cmd = handoff.command(&self.executable, &self.command);
        if let Some(temp) = &resources.temp {
            temp.env(&mut cmd);
        }
        let mut witness = None;
        if self.tree == Tree::Group && super::handoff::GROUP_WITNESS {
            let path = crate::machine::witness::witness_dir(&self.ack);
            std::fs::create_dir(&path).map_err(|e| format!("group witness folder: {e}"))?;
            let me = procs::this_process().map_err(|d| d.cause)?;
            witness = Some(crate::machine::witness::GroupWitness::new(&self.ack, me));
        }
        let child = handoff
            .spawn(cmd, deadline)
            .map_err(|e| timed_why(deadline, e))?;
        let pending = match handoff.peer(&child, deadline) {
            Ok(pending) => pending,
            Err(e) => {
                super::handoff::stop(child);
                return Err(timed_why(deadline, e));
            }
        };
        if let Some(witness) = &mut witness
            && let Err(why) = witness.begin(child.id())
        {
            super::handoff::stop(child);
            return Err(format!("the group witness could not be written: {why}"));
        }
        resources.witness = witness;
        Ok((child, pending))
    }

    fn confirm_inherited(record: &crate::store::LaunchRecord) -> Result<(), String> {
        if let Some(dir) = &record.slice_dir {
            return Tree::Slice(dir.clone()).confirm();
        }
        if crate::machine::units::group::members::within(record.group)? {
            return Ok(());
        }
        Err("the launcher is outside its enclosing run".into())
    }
}

/// Keep the admission guard while checking a fresh sample after any attachment and receipt I/O.
fn after_attachment<T>(
    attach: impl FnOnce() -> fastgate_diag::Result<Option<T>>,
    sample: impl FnOnce(&T) -> fastgate_diag::Result<()>,
) -> fastgate_diag::Result<Option<T>> {
    let attached = attach()?;
    if let Some(guard) = &attached {
        sample(guard)?;
    }
    Ok(attached)
}

fn start_fault(why: String) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(&code::COMMAND_NOT_RUN, why))
}

fn timed_why(deadline: Option<Instant>, fault: impl std::fmt::Display) -> String {
    super::check_time(deadline, None)
        .err()
        .map_or_else(|| fault.to_string(), |d| d.cause)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn a_drop_in_available_memory_during_attachment_keeps_the_gate_closed() {
        let available = std::cell::Cell::new(20 << 30);
        let look = || crate::launch::Reading {
            available: available.get(),
            total: 64 << 30,
            full10: None,
        };
        let sample = || match super::super::start_block(&look(), 10 << 30) {
            Some(why) => Err(Box::new(Diagnostic::error(&code::WOULD_WAIT, why))),
            None => Ok(()),
        };
        assert!(sample().is_ok(), "the preliminary sample allows startup");
        let result = after_attachment(
            || {
                available.set(5 << 30);
                Ok(Some("attached gate"))
            },
            |_| sample(),
        );
        let stopped = result.expect_err("the attached gate cannot be authorized");
        assert_eq!(stopped.code.id, code::WOULD_WAIT.id);
    }

    #[test]
    fn a_launcher_outside_its_tree_says_so() {
        let elsewhere = Tree::Slice(PathBuf::from("/sys/fs/cgroup/no-such.slice"));
        assert!(
            elsewhere
                .confirm()
                .expect_err("not in that slice")
                .contains("not in the run's slice")
        );
        let own = crate::machine::cgroup::own().expect("a cgroup");
        assert!(Tree::Slice(own).confirm().is_ok());
        // The test harness does not start each test in a process group of its own.
        let leads = rustix::process::getpgrp() == rustix::process::getpid();
        assert_eq!(Tree::Group.confirm().is_ok(), leads);
    }

    #[test]
    fn a_call_names_its_tree_and_a_malformed_one_is_refused() {
        let dir = Path::new("/q");
        let startup = StartTimers::begin(StartWindow::No);
        let mut v = args(
            &dir.join("run+1.ack"),
            &dir.join("c"),
            None,
            Some(Path::new("/sys/x")),
            true,
            Registration {
                run: RunId::new("r").unwrap(),
                seq: 1,
                ledger_root: Some("root-id".into()),
            },
            startup,
        );
        v.extend(["1", "/bin/true", "--", "true"].map(Into::into));
        let call = Call::parse(&v).expect("parses");
        assert_eq!(call.tree, Tree::Slice("/sys/x".into()));
        assert_eq!(call.watch, None);
        assert_eq!(call.startup.opening, startup.opening);
        assert_eq!(call.startup.memory, StartWindow::No);
        assert!(!call.options.low);
        // The options stand in this order before the rest.
        v.splice(
            ..0,
            [SCOPE_MEMORY, "5", WRITE_CAP, "7", LOW].map(Into::into),
        );
        let options = Call::parse(&v).expect("parses with its options").options;
        assert_eq!(
            (options.scope_memory, options.write_cap),
            (Some(5), Some(7))
        );
        assert!(options.low);
        v.retain(|a| a != "--");
        assert!(Call::parse(&v).is_none(), "no `--`");
        assert!(Tree::parse("slice:relative".as_ref()).is_none());
    }

    #[test]
    fn lease_ask_subtracts_reserved_external_memory() {
        let root = tempfile::tempdir().expect("temp");
        let store = Store::at(&root.path().join("queue")).expect("store");
        let run = RunId::new("ext-budget").expect("id");
        // Outside any other run, because this test can itself run inside one of another queue.
        let fixture = crate::launch::tests::fixture_queue(&store);
        let mut queue = crate::Queue::of_a_run(store.clone(), fixture.limits);
        queue.probe = fixture.probe;
        let lease = queue
            .admit(
                crate::ticket::fixture(run.clone(), root.path(), "p", "t", 1, 512 << 20),
                fastgate_schedule::Wait::No,
                &mut |_| {},
            )
            .expect("lease");
        let reg = lease.registration();
        let mut record = store.registered_launch(&reg).expect("record");
        record.registered = Some(reg.seq);
        record.slice_dir = Some(root.path().join("slice"));
        record.external_memory = std::num::NonZeroU64::new(128 << 20);
        let call = Call {
            ack: root.path().join("ext-budget+1.ack"),
            cancel: store.cancel_path(&run),
            registration: reg,
            watch: None,
            tree: Tree::Group,
            startup: StartTimers::begin(StartWindow::No),
            options: Options {
                foreground: None,
                memory_high: MemoryHigh::Unlimited,
                scope_memory: None,
                write_cap: None,
                low: false,
            },
            executable: vec!["fastgate".into()],
            command: vec!["true".into()],
        };
        let ask = call.lease_ask(&store, &record).expect("lease ask");
        assert_eq!(ask.memory, 384 << 20);
    }
}
