//! The test slots every Rust target of one run shares. Targets run in separate workers, each funded
//! with its own width, so each joins with one slot per thread of that width. The run itself joins
//! with the threads that no target holds any more, as [`SpareSlots`]. A target runs its cases on
//! its own slots, on the run's, and on another target's slot while that target has no case waiting.
//! The run's cases then fill the run's whole width, whichever target ends or asks first, and no
//! process runs on a slot nobody funded.
//!
//! Each slot is a file lock in the run's own folder, so a slot is free the moment its holder
//! ends, even when it ends abnormally. For a member `m`, the folder holds:
//! - `m.member`: locked while `m` is in the pool. A member whose lock is free has gone.
//! - `m.wants`: locked while `m` has a case waiting that it could start on a lent slot now: it
//!   is under its thread cap and its gate is open. A finished member stays to lend for such a
//!   member, and while a case runs on a slot it lent: a borrower that reaches its thread cap wants
//!   no further slot, but still needs the ones it runs on. No other can use what it lends.
//! - `m.busy`: locked while `m` wants a slot, or takes one of its own back. Nobody starts a case
//!   on a busy member's slots, so a slot it takes back is free once the case on it ends.
//! - `m.left`: made when `m` starts to leave. Nobody starts a case on its slots after.
//! - `m.slot-<k>`: locked by whoever runs work on `m`'s slot `k`.
//!
//! A member holds all its own slots while it builds, lists or runs doctests, because those use its
//! own width, and lends them only while it waits for another target's build, while it has no case
//! for a slot, and once its cases are done and before it leaves. It leaves only after every slot
//! it lent is back, so its width returns to the run only when nothing runs on it. It runs its own
//! cases on its own lent slots like any borrower, but starts none there while it takes a slot back.
//!
//! No target waits for one slot while another is free: once its build ended it goes on on the first
//! slot it gets, its own or a lent one. Only the whole width, for doctests and to leave, is its own.

use crate::builds::child;
use crate::builds::turn::{Grant, Turns};
use crate::runner::clock;
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_base::fs::flock::{self, FileLock, open_lock_file};
use fastgate_base::sync::lock;
use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The run folder's child that holds the slots. A target name cannot start with a dot.
const FOLDER: &str = ".rust-case-slots";
/// How often a member that waits for a slot, or lends its own, looks again.
const TICK: Duration = Duration::from_millis(5);
/// How often a lingering member checks whether another member still has a case waiting.
const LINGER_TICK: Duration = Duration::from_millis(20);
/// The run's lending lock. A member name starts with its process ID, so none takes this name.
const LENDING: &str = ".lending";

/// One own slot: held by its member, or lent to whoever takes it.
enum Own {
    Held(FileLock),
    Lent(File),
    /// A member with no shared folder runs alone; its slots are only counted.
    Alone,
}

/// The run's lock that says whether a finished target may stay to lend its slots: its coordinator
/// holds it while no target that could start waits for threads, and lets it go while one does, so
/// a lingering target leaves and its width goes to the waiting target.
pub struct Lending {
    path: PathBuf,
    held: Option<FileLock>,
}

impl Lending {
    /// The lending lock of the Rust targets of the run in folder `run`, held, or `None` when the
    /// pool cannot be made, which only keeps lingering targets as they were.
    pub fn make(run: &Folder) -> Option<Self> {
        Self::at(child(run, FOLDER).ok()?.path().to_owned())
    }

    pub(crate) fn at(dir: PathBuf) -> Option<Self> {
        let path = dir.join(LENDING);
        let held = FileLock::past_looks(open_lock_file(&path).ok()?).ok()?;
        Some(Self {
            path,
            held: Some(held),
        })
    }

    /// Says whether a target that could start waits for threads. A lock a waking look still holds
    /// for its moment is taken on the next call.
    pub fn set(&mut self, waiting: bool) {
        match (waiting, self.held.is_some()) {
            (true, true) => self.held = None,
            (false, false) => {
                let file = open_lock_file(&self.path).ok();
                self.held = file.and_then(|file| FileLock::past_looks(file).ok());
            }
            _ => {}
        }
    }
}

/// The look a wake's thread runs.
type Look = Box<dyn FnOnce() + Send>;

/// The wake of a member that lends: for the moment the run has a target waiting.
enum Wake {
    /// The run keeps no lending file, as a run with one target does: no target ever waits.
    Never,
    /// Sends once the coordinator lets the file go. A wake that ends without sending could not
    /// keep looking, so it counts as one.
    Armed(std::sync::mpsc::Receiver<()>),
    /// The look could not be set up, so a target could wait unseen.
    Failed,
}

/// Starts a thread on `spawn` that blocks on a shared lock of the run's lending file, which it gets
/// only once the coordinator lets the file go.
fn waiter(dir: &Path, spawn: impl FnOnce(Look) -> std::io::Result<()>) -> Wake {
    let path = dir.join(LENDING);
    if !path.exists() {
        return Wake::Never;
    }
    let Ok(file) = open_lock_file(&path) else {
        return Wake::Failed;
    };
    let (send, woken) = std::sync::mpsc::channel();
    let look = Box::new(move || {
        if file.lock_shared().is_ok() {
            let _ = file.unlock();
            let _ = send.send(());
        }
    });
    match spawn(look) {
        Ok(()) => Wake::Armed(woken),
        Err(_) => Wake::Failed,
    }
}

/// Starts `look` on a thread of its own.
fn thread(look: Look) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("fastgate lending wake".into())
        .spawn(look)
        .map(drop)
}

/// Threads of the run that no target holds, which the run's coordinator lends as test slots until
/// this is dropped. They are free for a target that asks long after the one that left them ended.
pub struct SpareSlots {
    _member: Member,
}

impl SpareSlots {
    /// Lends `slots` slots to the Rust targets of the run in folder `run`, or `None` when the pool
    /// cannot be made, which only costs sharing.
    pub fn lend(run: &Folder, slots: u32) -> Option<Self> {
        let dir = child(run, FOLDER).ok()?.path().to_owned();
        let member = Member::enter(dir, unique_name(), slots as usize, Instant::now())?;
        member.give_all();
        Some(Self { _member: member })
    }

    /// How many slots of targets that are gone still run a case of another target, as when a worker
    /// was killed while it lent them.
    pub fn orphaned(run: &Folder) -> u32 {
        let dir = run.path().join(FOLDER);
        let entries = std::fs::read_dir(&dir).into_iter().flatten().flatten();
        let used = entries.filter(|entry| {
            let name = entry.file_name();
            let owner = name.to_str().and_then(slot_name).map(|(owner, _)| owner);
            owner.is_some_and(|owner| {
                held(&dir, owner, "member") == Some(false)
                    && flock::held(&entry.path()) != Some(false)
            })
        });
        u32::try_from(used.count()).unwrap_or(u32::MAX)
    }
}

/// This target's place in the run's pool.
pub(in crate::runner) struct Member {
    /// The pool's folder, or `None` when the target runs alone.
    dir: Option<PathBuf>,
    name: String,
    own: Vec<Mutex<Own>>,
    signals: Mutex<Signals>,
    member: Mutex<Option<FileLock>>,
    deadline: Instant,
    /// The memory the run's cases and builds share, and this target's name in it.
    turns: Option<(Turns, (String, u32))>,
}

/// The memory of one launch, or none where the run shares none. It goes back only through
/// [`Memory::end`], with what became of the launch.
#[derive(Debug, Default)]
pub(in crate::runner) struct Memory(Option<Grant>);

/// What became of the processes of one launch.
#[derive(Debug)]
pub(in crate::runner) enum Ended {
    /// None started.
    NotStarted,
    /// Each one was shown gone.
    Gone,
    /// They were not shown gone, for this reason.
    Unknown(String),
}

impl Ended {
    /// Adds the end of a later launch for the same memory: one not shown gone outweighs all.
    pub(in crate::runner) fn add(&mut self, next: Self) {
        match (&*self, next) {
            (Self::Unknown(_), _) | (_, Self::NotStarted) => {}
            (_, next) => *self = next,
        }
    }

    /// The end of a native launch `ran`, as its supervisor showed it. An error of a launch whose
    /// processes are shown gone is the reason of a case that ended.
    pub(in crate::runner) fn of(ran: &fastgate_run::process::NativeRan) -> Self {
        if ran.retired {
            return Self::Gone;
        }
        let why = match &ran.finished {
            Ok(_) => "its supervisor did not show its processes gone".to_owned(),
            Err(why) => format!(
                "its supervisor did not show its processes gone: {}",
                why.cause
            ),
        };
        Self::Unknown(why)
    }
}

impl Memory {
    /// Gives it back as `ended` allows, or leaves it charged and stops the run. An error says why.
    pub(in crate::runner) fn end(self, ended: Ended) -> Result<(), String> {
        let Some(grant) = self.0 else {
            return Ok(());
        };
        match ended {
            Ended::NotStarted | Ended::Gone => grant.end(),
            Ended::Unknown(why) => Err(grant.keep(&why)),
        }
    }

    /// The grant, for a call that takes it over and settles it.
    pub(in crate::runner) fn into_grant(self) -> Option<Grant> {
        self.0
    }
}

/// What this member tells the others through its `wants` and `busy` files.
struct Signals {
    /// A case waits that the member could start on a lent slot now.
    wants: bool,
    /// How many of its own slots the member is taking back now.
    taking: usize,
    want_file: Flag,
    busy_file: Flag,
}

/// One signal file, locked while the signal is on.
struct Flag {
    file: Option<File>,
    held: Option<FileLock>,
}

impl Flag {
    fn off(file: Option<File>) -> Self {
        Self { file, held: None }
    }
}

impl Member {
    /// Joins the pool in `folder` with one slot per thread of the target's width, every one held. A
    /// pool that cannot be made or read leaves the target alone with its own width, as before there
    /// was a pool, so a fault here only costs sharing.
    pub(in crate::runner) fn join(width: u32, folder: &Folder, deadline: Instant) -> Self {
        let width = width.max(1) as usize;
        let joined = child(folder, FOLDER).ok().and_then(|dir| {
            let dir = dir.path().to_owned();
            Self::enter(dir, unique_name(), width, deadline)
        });
        joined.unwrap_or_else(|| Self::alone(width, deadline))
    }

    /// A member that shares nothing: its own width, counted only.
    pub(in crate::runner) fn alone(width: usize, deadline: Instant) -> Self {
        Self {
            dir: None,
            name: String::new(),
            own: (0..width).map(|_| Mutex::new(Own::Alone)).collect(),
            signals: Mutex::new(Signals::new(None, None)),
            member: Mutex::new(None),
            deadline,
            turns: None,
        }
    }

    fn enter(dir: PathBuf, name: String, width: usize, deadline: Instant) -> Option<Self> {
        // The run's other targets already look at these files. The member is busy until it holds every
        // own slot, or another target would borrow one first and this one could not join.
        let take = |what: &str| {
            let file = open_lock_file(&dir.join(format!("{name}.{what}"))).ok()?;
            FileLock::past_looks(file).ok()
        };
        let joining = take("busy")?;
        let member = take("member")?;
        let wants = open_lock_file(&dir.join(format!("{name}.wants"))).ok()?;
        let mut own = Vec::with_capacity(width);
        for slot in 0..width {
            own.push(Mutex::new(Own::Held(take(&format!("slot-{slot}"))?)));
        }
        let busy = joining.unlock().ok()?;
        Some(Self {
            dir: Some(dir),
            name,
            own,
            signals: Mutex::new(Signals::new(Some(wants), Some(busy))),
            member: Mutex::new(Some(member)),
            deadline,
            turns: None,
        })
    }

    /// How many slots the member brought: its own width.
    pub(in crate::runner) fn width(&self) -> usize {
        self.own.len()
    }

    /// Whether other targets can lend this member their slots.
    pub(in crate::runner) fn shares(&self) -> bool {
        self.dir.is_some()
    }

    /// Takes own slot `slot` back, waiting for a case another target runs on it, until the
    /// target's deadline. `false` when the deadline came first. The member is busy meanwhile, so
    /// the borrower starts no further case on the slot and it comes back once the case ends.
    pub(in crate::runner) fn take(&self, slot: usize) -> bool {
        self.until(|| self.look(slot).map(|held| held.then_some(())))
            .is_some()
    }

    /// Waits for the first slot the target can go on on: the own ones that are back, or else one
    /// that another target lends. `None` when the target's deadline came first.
    pub(in crate::runner) fn take_any(&self) -> Option<Ready> {
        self.until(|| {
            let width = self.held_slots()?.len();
            if width > 0 {
                return Some(Some(Ready { width, _lent: None }));
            }
            let lent = |slot| Ready {
                width: 1,
                _lent: Some(slot),
            };
            Some(self.borrow().map(lent))
        })
    }

    /// The own slots that are back now, each taken if nobody runs a case on it. `None` when a slot
    /// cannot be looked at.
    pub(in crate::runner) fn held_slots(&self) -> Option<Vec<usize>> {
        let mut held = Vec::new();
        for slot in 0..self.own.len() {
            if self.look(slot)? {
                held.push(slot);
            }
        }
        Some(held)
    }

    /// Asks `look` until it has an answer. `None` when `look` cannot go on or the target's deadline
    /// came. The member is busy while it waits, and the wait is no part of the target's own time.
    fn until<T>(&self, look: impl Fn() -> Option<Option<T>>) -> Option<T> {
        let mut taking = None;
        loop {
            if let Some(answer) = look()? {
                return Some(answer);
            }
            if taking.is_none() {
                if !self.may_wait("a test slot") {
                    return None;
                }
                taking = Some(Taking::start(self));
                continue;
            }
            if clock::now() >= self.deadline {
                return None;
            }
            fastgate_base::trace::record_poll_wakeup();
            clock::wait(TICK);
        }
    }

    /// Takes own slot `slot` if nobody runs a case on it: whether the member holds it now, or
    /// `None` when its file cannot be locked.
    fn look(&self, slot: usize) -> Option<bool> {
        let mut own = lock(&self.own[slot]);
        let state = std::mem::replace(&mut *own, Own::Alone);
        *own = match state {
            Own::Lent(file) => match FileLock::try_exclusive(file) {
                Ok(held) => Own::Held(held),
                // `try_exclusive` consumed the file; open it again for the next try.
                Err(TryLockError::WouldBlock) => Own::Lent(self.reopen(slot)?),
                Err(TryLockError::Error(_)) => return None,
            },
            held => held,
        };
        Some(!matches!(*own, Own::Lent(_)))
    }

    /// Lends own slot `slot` to the run's other targets.
    pub(in crate::runner) fn give(&self, slot: usize) {
        let mut own = lock(&self.own[slot]);
        if let Own::Held(_) = &*own
            && let Own::Held(held) = std::mem::replace(&mut *own, Own::Alone)
        {
            *own = match held.unlock() {
                Ok(file) => Own::Lent(file),
                // A lock that cannot be released stays held: the slot is only not lent.
                Err(_) => return,
            };
        }
    }

    /// Takes every own slot back. `false` when the deadline came first.
    pub(in crate::runner) fn take_all(&self) -> bool {
        // Busy until it has them all, so nobody starts a case on one between two takes.
        let _taking = Taking::start(self);
        (0..self.own.len()).all(|slot| self.take(slot))
    }

    /// Lends every own slot.
    pub(in crate::runner) fn give_all(&self) {
        (0..self.own.len()).for_each(|slot| self.give(slot));
    }

    /// Says whether this member has a case waiting that it could start on a lent slot now, so
    /// nobody borrows its slots while it has, and a finished member stays to lend it theirs.
    pub(in crate::runner) fn wants(&self, wants: bool) {
        let mut signals = lock(&self.signals);
        signals.wants = wants;
        self.show(&mut signals);
    }

    /// Brings the signal files in line with the signals.
    fn show(&self, signals: &mut Signals) {
        let busy = signals.wants || signals.taking > 0;
        self.set(&mut signals.want_file, "wants", signals.wants);
        self.set(&mut signals.busy_file, "busy", busy);
    }

    fn set(&self, flag: &mut Flag, what: &str, on: bool) {
        match (on, flag.held.is_some()) {
            (true, false) => {
                if let Some(file) = flag.file.take() {
                    // Another member holds it only for the moment it takes to look.
                    match FileLock::exclusive(file) {
                        Ok(held) => flag.held = Some(held),
                        Err(_) => flag.file = self.reopen_named(what),
                    }
                }
            }
            (false, true) => {
                if let Some(held) = flag.held.take() {
                    flag.file = held.unlock().ok().or_else(|| self.reopen_named(what));
                }
            }
            _ => {}
        }
    }

    /// This thread is about to wait for `what`, which another part of the run may hold. `false`
    /// when it may not, because the target could not show a build of its own gone: it ends then.
    #[track_caller]
    fn may_wait(&self, what: &str) -> bool {
        self.turns
            .as_ref()
            .is_none_or(|(turns, _)| turns.waits(what).is_ok())
    }

    /// The member, whose cases take their memory from `turns`.
    pub(in crate::runner) fn sharing(mut self, turns: Option<(Turns, (String, u32))>) -> Self {
        self.turns = turns;
        self
    }

    /// Waits for the memory of one launch that takes at most `each` bytes, which the caller holds
    /// until the launch is gone. `None` when the target's deadline came first or `stop` says so.
    /// Whatever holds the memory is the run's other work, or work of this target that runs.
    pub(in crate::runner) fn memory(
        &self,
        each: u64,
        stop: &dyn Fn() -> bool,
    ) -> Result<Option<Memory>, String> {
        let Some((turns, (member, place))) = &self.turns else {
            return Ok(Some(Memory::default()));
        };
        loop {
            turns.waits("memory")?;
            if let Some(grant) = turns.launch((member, *place), each)? {
                return Ok(Some(Memory(Some(grant))));
            }
            if stop() || clock::now() >= self.deadline {
                turns.no_launch((member, *place))?;
                return Ok(None);
            }
            fastgate_base::trace::record_poll_wakeup();
            clock::wait(TICK);
        }
    }

    /// One free slot of another member that has no case waiting, or one of this member's own lent
    /// slots while it takes none back, or `None` when there is none now.
    pub(in crate::runner) fn borrow(&self) -> Option<Borrowed> {
        let dir = self.dir.as_ref()?;
        for entry in std::fs::read_dir(dir).ok()?.flatten() {
            let file_name = entry.file_name();
            let Some((owner, _)) = file_name.to_str().and_then(slot_name) else {
                continue;
            };
            if !self.may_use(dir, owner) {
                continue;
            }
            let Ok(file) = open_lock_file(&entry.path()) else {
                continue;
            };
            let Ok(lock) = FileLock::try_exclusive(file) else {
                continue;
            };
            let borrowed = Borrowed {
                _lock: lock,
                owner: owner.to_owned(),
            };
            // The owner may have started to leave, or got a case, after the first look.
            if self.usable(&borrowed) {
                return Some(borrowed);
            }
        }
        None
    }

    /// Whether a case may start now on the slot this member borrowed.
    pub(in crate::runner) fn usable(&self, slot: &Borrowed) -> bool {
        self.dir
            .as_ref()
            .is_some_and(|dir| self.may_use(dir, &slot.owner))
    }

    /// Whether this member may start a case on a lent slot of `owner`: another one still in the
    /// pool, not leaving and with no case of its own waiting, or itself while it takes none back.
    fn may_use(&self, dir: &Path, owner: &str) -> bool {
        if owner == self.name {
            lock(&self.signals).taking == 0
        } else {
            lends(dir, owner)
        }
    }

    /// Stays in the pool while another member wants a slot or runs on one of this member's, so its
    /// cases can still run on them, until the target's deadline, a stop, or the moment the run has
    /// a target that waits for threads, which its lending lock wakes it for. A member with a case
    /// waiting that it cannot start, at its thread cap or behind its closed gate, is not waited for
    /// unless it runs on a slot of this member. Gives the time it stayed, or zero when it did not
    /// wait.
    pub(in crate::runner) fn linger(&self, stop: impl Fn() -> bool) -> Duration {
        self.linger_on(stop, thread)
    }

    /// [`Member::linger`], with its wake started on `spawn`. A member whose wake cannot be set up
    /// lends nothing, because a target could then wait for its width unseen until its deadline.
    fn linger_on(
        &self,
        stop: impl Fn() -> bool,
        spawn: impl FnOnce(Look) -> std::io::Result<()>,
    ) -> Duration {
        let Some(dir) = self.dir.as_ref() else {
            return Duration::ZERO;
        };
        if lock(&self.member).is_none() || !self.may_wait("other targets") || self.run_waits() {
            return Duration::ZERO;
        }
        let woken = match waiter(dir, spawn) {
            Wake::Failed => return Duration::ZERO,
            Wake::Never => None,
            Wake::Armed(woken) => Some(woken),
        };
        self.give_all();
        let mut started = None;
        // The wants come first: a borrower takes a slot before it stops wanting one, so a slot
        // taken between the two looks is seen by the second.
        while clock::now() < self.deadline
            && !stop()
            && (another_waits(dir, &self.name) || self.lent_in_use(dir))
        {
            started.get_or_insert_with(Instant::now);
            fastgate_base::trace::record_poll_wakeup();
            match woken.as_ref().map(|woken| woken.recv_timeout(LINGER_TICK)) {
                Some(Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected)) => break,
                Some(Err(std::sync::mpsc::RecvTimeoutError::Timeout)) => {}
                None => std::thread::sleep(LINGER_TICK),
            }
        }
        started.map_or(Duration::ZERO, |started| started.elapsed())
    }

    /// Whether the run has a target that waits for threads now: its coordinator let its lending
    /// lock go. A slot this member no longer needs then goes back to the run with its width, not to
    /// a borrower whose case it would have to wait for before it leaves.
    pub(in crate::runner) fn run_waits(&self) -> bool {
        let Some(dir) = self.dir.as_ref() else {
            return false;
        };
        let path = dir.join(LENDING);
        path.exists() && flock::held(&path) == Some(false)
    }

    /// Whether another member runs on a slot this member lent.
    fn lent_in_use(&self, dir: &Path) -> bool {
        self.own.iter().enumerate().any(|(slot, own)| {
            matches!(*lock(own), Own::Lent(_))
                && held(dir, &self.name, &format!("slot-{slot}")) == Some(true)
        })
    }

    /// Leaves the pool: no case starts on its slots after this, and it returns once every slot it
    /// lent is back or the target's deadline came. `false` when a slot was still lent at the
    /// deadline.
    pub(in crate::runner) fn leave(&self) -> bool {
        let Some(dir) = self.dir.as_ref() else {
            return true;
        };
        if lock(&self.member).is_none() {
            return true;
        }
        let marked = open_lock_file(&dir.join(format!("{}.left", self.name))).is_ok();
        let back = marked && self.take_all();
        for own in &self.own {
            *lock(own) = Own::Alone;
        }
        let mut signals = lock(&self.signals);
        signals.want_file.held = None;
        signals.busy_file.held = None;
        drop(signals);
        *lock(&self.member) = None;
        back
    }

    fn reopen(&self, slot: usize) -> Option<File> {
        self.reopen_named(&format!("slot-{slot}"))
    }

    fn reopen_named(&self, what: &str) -> Option<File> {
        let dir = self.dir.as_ref()?;
        open_lock_file(&dir.join(format!("{}.{what}", self.name))).ok()
    }
}

impl Drop for Member {
    fn drop(&mut self) {
        self.leave();
    }
}

impl Signals {
    fn new(wants: Option<File>, busy: Option<File>) -> Self {
        Self {
            wants: false,
            taking: 0,
            want_file: Flag::off(wants),
            busy_file: Flag::off(busy),
        }
    }
}

/// One own slot the member takes back; the member stays busy until every such take ends.
struct Taking<'m>(&'m Member);

impl<'m> Taking<'m> {
    fn start(member: &'m Member) -> Self {
        let mut signals = lock(&member.signals);
        signals.taking += 1;
        member.show(&mut signals);
        Self(member)
    }
}

impl Drop for Taking<'_> {
    fn drop(&mut self) {
        let mut signals = lock(&self.0.signals);
        signals.taking -= 1;
        self.0.show(&mut signals);
    }
}

/// A lent slot, held until this is dropped.
pub(in crate::runner) struct Borrowed {
    _lock: FileLock,
    owner: String,
}

/// What a target goes on on once its build ended: its own slots that are back, or one lent slot,
/// held until this is dropped.
pub(in crate::runner) struct Ready {
    /// How many processes may run on it.
    pub width: usize,
    _lent: Option<Borrowed>,
}

/// Whether `owner` lends its slots now: in the pool, not leaving, and not busy.
fn lends(dir: &Path, owner: &str) -> bool {
    !dir.join(format!("{owner}.left")).exists()
        && held(dir, owner, "member") == Some(true)
        && held(dir, owner, "busy") == Some(false)
}

/// Whether another member of the pool, still in it, wants a slot.
fn another_waits(dir: &Path, name: &str) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let file_name = entry.file_name();
        let Some(owner) = file_name.to_str().and_then(|n| n.strip_suffix(".member")) else {
            return false;
        };
        owner != name
            && !dir.join(format!("{owner}.left")).exists()
            && held(dir, owner, "member") == Some(true)
            && held(dir, owner, "wants") == Some(true)
    })
}

/// Whether someone holds `owner`'s lock `what`, or `None` when it cannot be told. A free lock is
/// released at once, so a look never keeps it.
fn held(dir: &Path, owner: &str, what: &str) -> Option<bool> {
    flock::held(&dir.join(format!("{owner}.{what}")))
}

/// The member and slot a slot file names.
fn slot_name(name: &str) -> Option<(&str, usize)> {
    let (owner, slot) = name.rsplit_once(".slot-")?;
    Some((owner, slot.parse().ok()?))
}

/// A member name no other member of the run has: this process, the time and a counter.
fn unique_name() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    format!(
        "{}-{nanos}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

#[cfg(test)]
mod tests;
