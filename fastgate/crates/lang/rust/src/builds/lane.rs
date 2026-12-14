//! Build lanes: Cargo build folders in fastgate's home that the checkouts of one project take
//! turns on, one run at a time. To Cargo a lane looks like one checkout whose files change, so
//! Cargo decides by its own rules what is still good, and an outside crate is compiled once.
//!
//! Cargo gives a workspace's own crates the same names in every checkout, except that the path of
//! the workspace wrapper is part of them. So each checkout gets a wrapper path of its own, made
//! from its ID, and keeps its own crates beside every other checkout's. The check for stale builds
//! guards the rest: its records, in the lane too, name the folder each unit was built from and the
//! contents it read there, so a checkout that was edited, restored or copied gets its own code.
//!
//! A lane heals itself when it changes hands: what Cargo did not make there goes, and so does what
//! changed after Cargo made it. Cargo then makes it again. A lane that cannot be healed is emptied.
//!
//! The folder of a project's lanes holds, for lane `n`:
//! - `n/lock`: locked by the run that has the lane, whose ID it holds. Every process of the run
//!   inherits the open file, so whatever outlives the run keeps the lane busy.
//! - `n/state.json`: who used it, and what Cargo made in it for them.
//! - `n/key.json`: what every checkout that builds there must agree on, since the first build.
//! - `n/cold.json`: how long the builds took until one succeeded.
//! - `n/ids/<id>/env`: the ID's wrapper, a link to `env`, which runs the compiler it is given.
//! - `n/build`: Cargo's build folder.
//!
//! A lane that is being removed is called `.removed-<n>-<time>`, so no run finds it.

mod key;
mod reasons;
pub(super) mod search;

use fastgate_base::fs::{atomic, file, flock, regular};
use fastgate_base::time::{millis, now_ms};
use fastgate_run::placement::Lane;
use fastgate_workspace::config::Run;
use key::Key;
use reasons::Crates;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

/// The most lanes one project has.
const MOST: u32 = 4;
/// The longest a run waits for a lane, whatever the lanes' records say.
const LONGEST_WAIT: Duration = Duration::from_secs(15 * 60);
const POLL: Duration = Duration::from_millis(50);
/// How long a run that waits goes without a new look at the lanes' keys, or at the room for its
/// build when it could fill one more lane.
const ASK_AGAIN: Duration = Duration::from_secs(1);
const LOCK: &str = "lock";
const STATE: &str = "state.json";
const KEY: &str = "key.json";
const COLD: &str = "cold.json";
const REMOVED: &str = ".removed-";
const MAX_RECORD: usize = 64 << 20;

/// What a lane keeps about its users. Only the run that holds the lane writes it.
#[derive(Default, Serialize, Deserialize)]
struct State {
    /// The ID of the last run's checkout.
    last: Option<String>,
    /// The checkout of each ID.
    users: BTreeMap<String, User>,
    /// What Cargo made for one checkout alone, below the build folder, and that checkout's ID.
    made: BTreeMap<PathBuf, String>,
}

#[derive(Serialize, Deserialize)]
struct User {
    checkout: PathBuf,
    workspace: PathBuf,
    /// The names of its own crates.
    crates: BTreeSet<String>,
}

/// How long the builds in a lane took until one succeeded, and whether one has. Until then the
/// lane is being filled.
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
struct Cold {
    ms: u64,
    filled: bool,
}

/// A checkout whose builds can share a lane, as far as anyone can tell before they start.
pub struct Checkout {
    root: PathBuf,
    workspace: PathBuf,
    /// The name that another checkout, made at the same path later, does not get.
    id: String,
    crates: Crates,
    key: Key,
    /// The ID of its run.
    run: String,
}

impl Checkout {
    /// The checkout at `root`, for the run `run` that builds `runs`, some of the project's Cargo
    /// runs `all`. An error says why it cannot share a lane.
    pub fn of(root: &Path, runs: &[&Run], all: &[&Run], run: &str) -> Result<Self, String> {
        let root = fastgate_base::path::canonical(root).map_err(|why| why.to_string())?;
        let (workspace, key) = reasons::workspace_of(&root, runs, all)?;
        Ok(Self {
            id: id(&workspace)?,
            crates: reasons::shareable(&root, runs, &workspace)?,
            root,
            workspace,
            key,
            run: run.to_owned(),
        })
    }
}

/// The lanes of one project.
pub struct Lanes(PathBuf);

/// One lane as `fastgate cache` shows it.
#[derive(Serialize)]
pub struct Info {
    pub lane: u32,
    pub bytes: u64,
    pub last_used_unix_ms: Option<u64>,
    /// Whether a run holds it, when that was asked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub busy: Option<bool>,
}

/// What a prune removed, or would remove.
#[derive(Default)]
pub struct Pruned {
    pub lanes: Vec<Info>,
    /// Whether a lane stayed because a run holds it.
    pub busy: bool,
    /// What could not be removed, and why.
    pub failed: Vec<String>,
}

/// Asked before each pause of a run that waits, with the lane that has been busy longest, the run
/// in it, for how many milliseconds, and how many this run waits in all at most. No ends the wait.
pub type GoOn<'a> = &'a mut dyn FnMut(u32, String, u64, u64) -> bool;

/// A lane this run has. The lock goes with the last process that holds the open file, so it is
/// never unlocked by hand.
pub struct Held {
    pub lane: Lane,
    _lock: File,
}

impl Lanes {
    pub fn at(root: PathBuf) -> Self {
        Self(root)
    }

    /// The names of the project's folders that `wanted` takes.
    fn names<T>(&self, wanted: impl Fn(&str) -> Option<T>) -> Vec<T> {
        let entries = fs::read_dir(&self.0).into_iter().flatten().flatten();
        entries
            .filter_map(|entry| wanted(entry.file_name().to_str()?))
            .collect()
    }

    pub fn numbers(&self) -> Vec<u32> {
        self.names(|name| name.parse().ok())
    }

    /// The folder of each lane.
    pub(super) fn dirs(&self) -> Vec<PathBuf> {
        let numbers = self.numbers().into_iter();
        numbers.map(|number| self.dir(number)).collect()
    }

    /// What is left of lanes whose removal did not end.
    fn left(&self) -> Vec<PathBuf> {
        self.names(|name| name.starts_with(REMOVED).then(|| self.0.join(name)))
    }

    /// The bytes of what is left of removed lanes.
    pub fn left_bytes(&self) -> u64 {
        self.left().iter().map(|path| search::bytes(path)).sum()
    }

    fn dir(&self, number: u32) -> PathBuf {
        self.0.join(number.to_string())
    }

    /// When a run last took the lane, in milliseconds of Unix time.
    fn used_at(&self, number: u32) -> Option<u64> {
        let lock = fs::metadata(self.dir(number).join(LOCK)).ok()?;
        let age = lock.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
        Some(millis(age))
    }

    /// Takes a lane no run has and whose key `checkout` agrees with: one that it used before, else
    /// the one used last. An error names the one free lane that nobody can use.
    pub fn free(&self, checkout: &Checkout) -> Result<Option<Held>, String> {
        self.first_free(checkout, &self.numbers())
    }

    fn first_free(&self, checkout: &Checkout, numbers: &[u32]) -> Result<Option<Held>, String> {
        let knows = |n| self.dir(n).join("ids").join(&checkout.id).exists();
        let mut numbers = numbers.to_owned();
        numbers.sort_by_cached_key(|&n| Reverse((knows(n), self.used_at(n))));
        let mut broken = None;
        for number in numbers {
            match self.lock(number, checkout, None) {
                Ok(None) => {}
                Ok(held) => return Ok(held),
                Err(why) => broken = Some(why),
            }
        }
        broken.map_or(Ok(None), Err)
    }

    /// Takes a lane, and waits for a busy one as long as that costs less than filling another one,
    /// which is the longest time a first fill took. Then the run fills another one, when there is
    /// `room` for the build now. Otherwise it goes on waiting, until `limit` or the longest wait.
    /// It waits for no lane whose key it does not agree with.
    pub fn take(
        &self,
        checkout: &Checkout,
        limit: Instant,
        room: &dyn Fn() -> bool,
        go_on: GoOn<'_>,
    ) -> Result<Held, String> {
        let began = Instant::now();
        let longest = began + LONGEST_WAIT;
        let last = limit.min(longest);
        let (mut look, mut ask, mut others) = (began, began, BTreeMap::new());
        loop {
            let (now, numbers) = (Instant::now(), self.numbers());
            if now >= look {
                look = now + ASK_AGAIN;
                let key = |n| read::<Key>(&self.dir(n).join(KEY));
                let differs = |&n: &u32| Some((n, key(n)?.agrees(&checkout.key).err()?));
                others = numbers.iter().filter_map(differs).collect();
            }
            let mut fit = numbers.clone();
            fit.retain(|number| !others.contains_key(number));
            if let Some(held) = self.first_free(checkout, &fit)? {
                return Ok(held);
            }
            let known = numbers.iter().filter_map(|&n| self.cold(n)).max();
            let worth = match known {
                _ if fit.is_empty() => began,
                Some(ms) => longest.min(began + Duration::from_millis(ms)),
                None => longest,
            };
            if now >= worth.max(ask) && now < limit {
                ask = now + ASK_AGAIN;
                if (fit.is_empty() || room())
                    && let Some(held) = self.fill(&numbers, &others, checkout)?
                {
                    return Ok(held);
                }
            }
            if now >= last {
                let waited = fastgate_base::format::duration(millis(now - began));
                return Err(format!("every build lane stayed busy for {waited}"));
            }
            let (lane, run, held) = self.busy(if fit.is_empty() { &numbers } else { &fit });
            if !go_on(lane, run, held, millis(last - began)) {
                return Err("the run was interrupted".into());
            }
            std::thread::sleep(POLL);
        }
    }

    /// Takes a new lane, or when the project may have no more, empties and takes the free one of
    /// `others` that was not used for longest. `others` says what each of them disagrees on.
    fn fill(
        &self,
        numbers: &[u32],
        others: &BTreeMap<u32, String>,
        checkout: &Checkout,
    ) -> Result<Option<Held>, String> {
        let why = others.first_key_value();
        let why = why.map(|(n, what)| format!(". Lane {n} has {what}"));
        let why = why.unwrap_or_default();
        if let Some(new) = (1..=MOST).find(|number| !numbers.contains(number)) {
            let dir = self.dir(new);
            return match atomic::private_dir_builder().create(&dir) {
                Err(why) if why.kind() != io::ErrorKind::AlreadyExists => {
                    Err(format!("{} could not be made: {why}", dir.display()))
                }
                _ => self.lock(new, checkout, Some(&why)),
            };
        }
        let mut others: Vec<u32> = others.keys().copied().collect();
        others.sort_by_cached_key(|&n| self.used_at(n));
        let mut taken = others
            .into_iter()
            .map(|n| self.lock(n, checkout, Some(&why)));
        taken.find_map(Result::transpose).transpose()
    }

    /// How long filling lane `number` took, or `None` when it is not filled.
    fn cold(&self, number: u32) -> Option<u64> {
        let cold: Cold = read(&self.dir(number).join(COLD))?;
        cold.filled.then_some(cold.ms)
    }

    /// The lane that has been busy longest, the run in it, and for how many milliseconds.
    fn busy(&self, numbers: &[u32]) -> (u32, String, u64) {
        let used = |&n: &u32| (self.used_at(n).unwrap_or(u64::MAX), n);
        let (since, lane) = numbers.iter().map(used).min().unwrap_or_default();
        let run = fs::read_to_string(self.dir(lane).join(LOCK)).unwrap_or_default();
        (lane, run, now_ms().saturating_sub(since))
    }

    /// Locks lane `number` and prepares it for `checkout`, for this process and every one it
    /// starts from now on. With `fill`, what the reason adds, a lane with another key is emptied
    /// first. `None` when another run has it or the key differs, an error when nobody can use it.
    fn lock(
        &self,
        number: u32,
        checkout: &Checkout,
        fill: Option<&str>,
    ) -> Result<Option<Held>, String> {
        let dir = self.dir(number);
        let Some((lock, id)) = locked(&dir) else {
            return Ok(None);
        };
        if !enter(&dir, checkout, fill.is_some())? {
            return Ok(None);
        }
        let text = |why: io::Error| format!("{}: {why}", dir.display());
        lock.set_len(0).map_err(text)?;
        (&lock).write_all(checkout.run.as_bytes()).map_err(text)?;
        inherit(&lock).map_err(text)?;
        let why = fill.unwrap_or_default();
        Ok(Some(Held {
            lane: Lane {
                name: format!("build lane {number}, {}{why}", dir.display()),
                dir,
                id: checkout.id.clone(),
                lock: id,
            },
            _lock: lock,
        }))
    }

    /// Every lane with its size, the one unused longest first.
    pub fn list(&self) -> Vec<Info> {
        let info = |lane| Info {
            lane,
            bytes: search::bytes(&self.dir(lane)),
            last_used_unix_ms: self.used_at(lane),
            busy: Some(flock::held(&self.dir(lane).join(LOCK)) != Some(false)),
        };
        let mut lanes: Vec<Info> = self.numbers().into_iter().map(info).collect();
        lanes.sort_by_key(|lane| lane.last_used_unix_ms);
        lanes
    }

    /// Removes what is left of removed lanes, and every lane that no run holds, each under its
    /// lock. It goes on after a failure. Without `apply` it only says which lanes it would remove.
    pub fn prune(&self, apply: bool) -> Pruned {
        let mut pruned = Pruned::default();
        if apply {
            let left = self.left();
            let removed = left.iter().map(|path| search::remove(path));
            pruned.failed.extend(removed.filter_map(Result::err));
        }
        for lane in self.list() {
            let Some(_lock) = locked(&self.dir(lane.lane)) else {
                pruned.busy = true;
                continue;
            };
            let removed = if apply {
                self.remove(lane.lane)
            } else {
                Ok(())
            };
            match removed {
                Ok(()) => pruned.lanes.push(Info { busy: None, ..lane }),
                Err(why) => pruned.failed.push(why),
            }
        }
        pruned
    }

    /// Removes lane `number`, whose lock the caller holds to the end. Nobody finds the lane under
    /// its new name.
    fn remove(&self, number: u32) -> Result<(), String> {
        let dir = self.dir(number);
        let aside = self.0.join(format!("{REMOVED}{number}-{}", now_ms()));
        let moved = fs::rename(&dir, &aside);
        moved.map_err(|why| format!("{}: {why}", dir.display()))?;
        search::remove(&aside)
    }

    /// Removes each lane that no run has and none took for `age`, and what is left of removed
    /// lanes. What cannot be removed stays for the next time.
    pub fn expire(&self, age: Duration) {
        for path in self.left() {
            let _ = search::remove(&path);
        }
        let idle = |number: &u32| {
            let used = self.used_at(*number);
            used.is_some_and(|used| now_ms().saturating_sub(used) > millis(age))
        };
        for number in self.numbers().into_iter().filter(idle) {
            // A run may have taken the lane and ended since the look at its time.
            if let Some(_lock) = locked(&self.dir(number))
                && idle(&number)
            {
                let _ = self.remove(number);
            }
        }
    }
}

/// The lock of the lane at `dir` with the lock file's identity, or `None` when a run has it.
pub(super) fn locked(dir: &Path) -> Option<(File, (u64, u64))> {
    let lock = flock::open_lock_file(&dir.join(LOCK)).ok()?;
    lock.try_lock().ok()?;
    let id = file::id_from_file(&lock).ok()?;
    let id = (id.device, id.inode);
    is_at(dir, id).then_some((lock, id))
}

/// Whether the lane at `dir` is still the one whose lock file is `id`. A lane that was removed has
/// its lock at a path that is gone or another lane's.
fn is_at(dir: &Path, id: (u64, u64)) -> bool {
    let now = File::open(dir.join(LOCK)).and_then(|now| file::id_from_file(&now));
    now.is_ok_and(|now| (now.device, now.inode) == id)
}

/// `lane`, unless somebody removed it since this run took it.
pub fn still_there(lane: &Lane) -> Result<Lane, String> {
    let there = is_at(&lane.dir, lane.lock).then(|| lane.clone());
    there.ok_or_else(|| {
        format!(
            "somebody removed {} while the run waited",
            lane.dir.display()
        )
    })
}

/// Lets every process started from now on inherit `file`.
fn inherit(file: &File) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    return Ok(rustix::io::fcntl_setfd(file, rustix::io::FdFlags::empty())?);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = file;
        Err(io::ErrorKind::Unsupported.into())
    }
}

fn read<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let bytes = regular::read(path, MAX_RECORD).ok()??;
    serde_json::from_slice(&bytes).ok()
}

fn write(path: &Path, record: &impl Serialize) -> Result<(), String> {
    let bytes = serde_json::to_vec(record).map_err(|why| why.to_string())?;
    atomic::write_unflushed(path, &bytes).map_err(|why| why.cause)
}

/// The ID of the checkout at `workspace`: its path and when its folder was made.
fn id(workspace: &Path) -> Result<String, String> {
    let made = fs::metadata(workspace).and_then(|meta| meta.created());
    let made = made.map_err(|why| format!("the checkout's age cannot be told: {why}"))?;
    let name = format!("{}\0{made:?}", workspace.display());
    Ok(fastgate_base::hex::encode(&Sha256::digest(name)[..16]))
}

/// Prepares the lane at `dir`, which this run holds, for the builds of `checkout`. Says no when the
/// lane has another key, unless the run came to `fill` it, which empties it first.
fn enter(dir: &Path, checkout: &Checkout, fill: bool) -> Result<bool, String> {
    let begin = |mut key: Key, mut state: State| {
        wrapper(dir, &checkout.id)?;
        let user = User {
            checkout: checkout.root.clone(),
            workspace: checkout.workspace.clone(),
            crates: checkout.crates.own.clone(),
        };
        state.users.insert(checkout.id.clone(), user);
        state.last = Some(checkout.id.clone());
        // Its presence says that the rest is whole, so it is written last.
        key.add(&checkout.key);
        write(&dir.join(KEY), &key)?;
        write(&dir.join(STATE), &state)
    };
    let (key, state) = (read::<Key>(&dir.join(KEY)), read(&dir.join(STATE)));
    let differs = |key: &Key| key.agrees(&checkout.key).is_err();
    let differs = key.as_ref().is_some_and(differs);
    if differs && !fill {
        return Ok(false);
    }
    if let (Some(key), Some(state)) = (key.filter(|_| !differs), state)
        && heal(dir, checkout, state).is_ok_and(|state| begin(key, state).is_ok())
    {
        return Ok(true);
    }
    empty(dir)?;
    begin(checkout.key.clone(), State::default()).map(|()| true)
}

/// Empties the lane at `dir`. Its record goes first, so that nobody takes what is left for whole.
fn empty(dir: &Path) -> Result<(), String> {
    let parts = [STATE, KEY, COLD, "ids", "build"];
    parts
        .iter()
        .try_for_each(|part| search::remove(&dir.join(part)))
}

/// Removes from the lane at `dir` what another checkout left there that could reach `checkout`, and
/// what only checkouts that are gone could use.
fn heal(dir: &Path, checkout: &Checkout, mut state: State) -> Result<State, String> {
    let build = build_dir(dir);
    let others = state.users.values().flat_map(|user| &user.crates);
    let mut own: BTreeSet<String> = others.chain(&checkout.crates.own).cloned().collect();
    own.retain(|name| !checkout.crates.outside.contains(name));
    if state.last.as_ref() != Some(&checkout.id) && build.exists() {
        let mut roots: Vec<&Path> = state.users.values().map(|user| &*user.checkout).collect();
        roots.retain(|root| *root != checkout.root);
        search::keep_only_cargos_files(&build, &own, (&checkout.root, &roots))?;
        // Every checkout's tests have this one folder for their files. Cargo makes it only once.
        let scratch = build.join("tmp");
        search::remove(&scratch)?;
        fs::create_dir(&scratch).map_err(|why| why.to_string())?;
    }
    state.users.retain(|user, User { workspace, .. }| {
        let there = id(workspace).as_ref() == Ok(user);
        if !there {
            crate::stale_guard::forget_gone(&build, workspace);
        }
        there || search::remove(&dir.join("ids").join(user)).is_err()
    });
    let mut made = BTreeMap::new();
    for path in search::of_one_checkout(&build, &own)? {
        // What nobody has yet was made by the last run.
        let owner = state.made.remove(&path).or_else(|| state.last.clone());
        match owner.filter(|owner| state.users.contains_key(owner)) {
            Some(owner) => _ = made.insert(path, owner),
            None => search::remove_unit(&build.join(path))?,
        }
    }
    state.made = made;
    Ok(state)
}

fn wrapper_path(dir: &Path, id: &str) -> PathBuf {
    dir.join("ids").join(id).join("env")
}

fn wrapper(dir: &Path, id: &str) -> Result<(), String> {
    let path = wrapper_path(dir, id);
    let made = path.parent().map_or(Ok(()), fs::create_dir_all);
    #[cfg(unix)]
    let made = made.and_then(|()| std::os::unix::fs::symlink("/usr/bin/env", &path));
    match made {
        Err(why) if why.kind() != io::ErrorKind::AlreadyExists => Err(why.to_string()),
        _ => Ok(()),
    }
}

/// The ID of the checkout that each part of the lane at `dir` was made for, by the part's path below
/// the build folder. What the last run made is not there yet.
pub(super) fn owners(dir: &Path) -> BTreeMap<PathBuf, String> {
    let state: Option<State> = read(&dir.join(STATE));
    state.unwrap_or_default().made
}

/// Cargo's build folder in the lane at `dir`.
pub(crate) fn build_dir(dir: &Path) -> PathBuf {
    dir.join("build")
}

/// The words that set Cargo's `build.<key>` to `path` for one call. They are no variable, because
/// a Cargo that a test or a build script starts would take that over.
pub(crate) fn config(key: &str, path: &Path) -> [String; 2] {
    let path = toml::Value::from(path.to_string_lossy().into_owned());
    ["--config".to_owned(), format!("build.{key}={path}")]
}

/// The words that send a Cargo call's builds to `lane`.
pub(super) fn cargo_args(lane: &Lane) -> Vec<String> {
    let wrapper = wrapper_path(&lane.dir, &lane.id);
    let wrapper = config("rustc-workspace-wrapper", &wrapper);
    [config("build-dir", &build_dir(&lane.dir)), wrapper].concat()
}

/// Adds a build that `took` this long to the time that filling `lane` took, until one succeeds.
pub(crate) fn built(lane: &Lane, took: Duration, passed: bool) {
    let path = lane.dir.join(COLD);
    let cold: Cold = read(&path).unwrap_or_default();
    if !cold.filled {
        let (ms, filled) = (cold.ms.saturating_add(millis(took)), passed);
        let _ = write(&path, &Cold { ms, filled });
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn a_lane_made_again_at_its_path_is_another_one() {
        let home = tempfile::tempdir().expect("temp");
        let dir = home.path().join("1");
        fs::create_dir(&dir).expect("a lane");
        let (_held, lock) = locked(&dir).expect("its lock");
        let (name, id) = (String::new(), String::new());
        let lane = Lane {
            name,
            dir: dir.clone(),
            id,
            lock,
        };
        assert!(still_there(&lane).is_ok() && locked(&dir).is_none());
        fs::rename(&dir, home.path().join("aside")).expect("a prune");
        assert!(still_there(&lane).is_err());
        fs::create_dir(&dir).expect("another lane");
        let _other = locked(&dir).expect("its lock");
        assert!(still_there(&lane).is_err());
    }
}
