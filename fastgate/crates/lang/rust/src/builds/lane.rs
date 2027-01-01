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
//! - `n/waits.json`: when runs waited for the lane in the last week.
//! - `n/ids/<id>/env`: the ID's wrapper, a link to `env`, which runs the compiler it is given. The
//!   link's time is when the checkout first took the lane, and its folder's when it last did.
//! - `n/ids/<id>/cold.json`: how long its builds took until one succeeded, in a lane others filled.
//! - `n/ids/<id>/waits.json`: when its runs waited in the last week before they took this lane.
//! - `n/build`: Cargo's build folder.
//!
//! A lane that is being removed is called `.removed-<n>-<time>`, so no run finds it.

mod key;
mod reasons;
pub(super) mod search;
#[cfg(target_os = "linux")]
pub(super) mod seeds;
mod wait;

use fastgate_base::fs::upkeep::{self, How, Look, Pruned, Rule};
use fastgate_base::fs::{atomic, file, regular};
use fastgate_base::time::unix_ms;
use fastgate_run::placement::Lane;
use fastgate_workspace::config::Run;
use key::Key;
use reasons::Crates;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;
pub use wait::GoOn;
pub(crate) use wait::built;

const LOCK: &str = "lock";
const STATE: &str = "state.json";
const KEY: &str = "key.json";
const COLD: &str = "cold.json";
const WAITS: &str = "waits.json";
const WRAPPER: &str = "env";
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

impl Info {
    /// The lane in `folder`, or `None` when that is what is left of a removed one.
    pub fn of(folder: &upkeep::Info) -> Option<Self> {
        Some(Self {
            lane: folder.id.parse().ok()?,
            bytes: folder.bytes,
            last_used_unix_ms: folder.last_used_unix_ms,
            busy: Some(folder.busy),
        })
    }
}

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
    pub fn dirs(&self) -> Vec<PathBuf> {
        let numbers = self.numbers().into_iter();
        numbers.map(|number| self.dir(number)).collect()
    }

    /// What is left of lanes whose removal did not end.
    fn left(&self) -> Vec<PathBuf> {
        let mut left = upkeep::folders(&self.0);
        left.retain(|dir| upkeep::is_left(dir));
        left
    }

    /// The bytes of what is left of removed lanes.
    pub fn left_bytes(&self) -> u64 {
        self.left().iter().map(|path| upkeep::bytes(path)).sum()
    }

    fn dir(&self, number: u32) -> PathBuf {
        self.0.join(number.to_string())
    }

    /// When a run last took the lane, in milliseconds of Unix time.
    fn used_at(&self, number: u32) -> Option<u64> {
        changed(&self.dir(number).join(LOCK))
    }

    /// Takes one of the [`Lanes::known`] lanes that no run has and whose key `checkout` agrees with:
    /// the one that it used last, else the one that anyone did. An error names the one free lane
    /// that nobody can use.
    pub fn free(&self, checkout: &Checkout) -> Result<Option<Held>, String> {
        self.free_of(checkout, &self.numbers())
    }

    /// The same among `numbers`. When a lane that the checkout knows is broken, any other will do.
    fn free_of(&self, checkout: &Checkout, numbers: &[u32]) -> Result<Option<Held>, String> {
        let known = self.known(checkout, numbers);
        let held = self.first_free(checkout, &known);
        held.or_else(|_| self.first_free(checkout, numbers))
    }

    /// Those of `numbers` that have the own crates of `checkout`, or all when none has: in a lane
    /// that it does not know, a checkout builds all of them again.
    fn known(&self, checkout: &Checkout, numbers: &[u32]) -> Vec<u32> {
        let mut known = numbers.to_owned();
        known.retain(|&number| self.known_at(checkout, number).is_some());
        if known.is_empty() {
            numbers.clone_into(&mut known);
        }
        known
    }

    /// When `checkout` last took lane `number`.
    fn known_at(&self, checkout: &Checkout, number: u32) -> Option<u64> {
        changed(&own_dir(&self.dir(number), &checkout.id))
    }

    fn first_free(&self, checkout: &Checkout, numbers: &[u32]) -> Result<Option<Held>, String> {
        let mut numbers = numbers.to_owned();
        numbers.sort_by_cached_key(|&n| Reverse((self.known_at(checkout, n), self.used_at(n))));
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
                ram: None,
                no_ram: None,
            },
            _lock: lock,
        }))
    }

    /// Every lane with its size, the one unused longest first.
    pub fn list(&self) -> Vec<Info> {
        let lanes = upkeep::list(self.dirs());
        lanes.iter().filter_map(Info::of).collect()
    }

    /// Cleans the lanes as `rule` says, and removes what is left of removed ones, which a preview
    /// does not list.
    pub fn clean(&self, rule: &Rule<'_>, look: &mut Look) -> Pruned {
        let mut dirs = self.dirs();
        if !matches!(look.how, How::Preview) {
            dirs.extend(self.left());
        }
        upkeep::clean(dirs, rule, look)
    }
}

/// The lock of the lane at `dir` with the lock file's identity, or `None` when a run has it.
pub(super) fn locked(dir: &Path) -> Option<(File, (u64, u64))> {
    let lock = upkeep::locked(dir).ok()??;
    let id = file::id_from_file(&lock).ok()?;
    Some((lock, (id.device, id.inode)))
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
    fastgate_base::path::checkout_id(workspace).map(fastgate_base::hex::encode)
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
    let (key, state): (_, Option<State>) = (read::<Key>(&dir.join(KEY)), read(&dir.join(STATE)));
    let differs = |key: &Key| key.agrees(&checkout.key).is_err();
    let differs = key.as_ref().is_some_and(differs);
    if differs && !fill {
        return Ok(false);
    }
    #[cfg(target_os = "linux")]
    if let Some(state) = &state {
        restore_units(dir, &checkout.id, state, false)?;
    }
    if let (Some(key), Some(state)) = (key.filter(|_| !differs), state)
        && heal(dir, checkout, state).is_ok_and(|state| begin(key, state).is_ok())
    {
        return Ok(true);
    }
    empty(dir)?;
    begin(checkout.key.clone(), State::default()).map(|()| true)
}

/// A lane that has never held RAM units needs no extra per-unit look.
#[cfg(target_os = "linux")]
fn restore_units(dir: &Path, id: &str, state: &State, all: bool) -> Result<(), String> {
    if !dir
        .join("ram-units")
        .try_exists()
        .map_err(|e| e.to_string())?
    {
        return Ok(());
    }
    for (path, owner) in &state.made {
        if owner == id && super::old::days::unit_key(path) {
            let unit = build_dir(dir).join(path);
            super::incremental::outputs::restore(&unit, all).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
pub fn on_disk(_: &Lane) -> Result<(), String> {
    Ok(())
}

/// Return linked outputs to the lane before a build without a memory grant.
#[cfg(target_os = "linux")]
pub fn on_disk(lane: &Lane) -> Result<(), String> {
    if !lane
        .dir
        .join("ram-units")
        .try_exists()
        .map_err(|e| e.to_string())?
    {
        return Ok(());
    }
    let state = read(&lane.dir.join(STATE)).ok_or("missing lane record")?;
    restore_units(&lane.dir, &lane.id, &state, true)
}

/// Empties the lane at `dir`. Its record goes first, so that nobody takes what is left for whole.
fn empty(dir: &Path) -> Result<(), String> {
    let parts = [
        STATE,
        KEY,
        COLD,
        WAITS,
        super::old::days::FILE,
        "ids",
        "ram-units",
        "build",
    ];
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
        there || search::remove(&own_dir(dir, user)).is_err()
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

/// What the lane at `dir` keeps for the checkout `id`.
fn own_dir(dir: &Path, id: &str) -> PathBuf {
    dir.join("ids").join(id)
}

pub(super) fn wrapper_path(dir: &Path, id: &str) -> PathBuf {
    own_dir(dir, id).join(WRAPPER)
}

/// When `path` last changed, in milliseconds of Unix time.
fn changed(path: &Path) -> Option<u64> {
    unix_ms(fs::metadata(path).ok()?.modified().ok()?)
}

fn wrapper(dir: &Path, id: &str) -> Result<(), String> {
    let path = wrapper_path(dir, id);
    let own = path.parent().unwrap_or(dir);
    let made = fs::create_dir_all(own);
    #[cfg(unix)]
    let made = made.and_then(|()| std::os::unix::fs::symlink("/usr/bin/env", &path));
    match made {
        Err(why) if why.kind() != io::ErrorKind::AlreadyExists => Err(why.to_string()),
        _ => {
            // Without its time, the checkout only takes another lane next time.
            let _ = File::open(own).and_then(|own| own.set_modified(SystemTime::now()));
            Ok(())
        }
    }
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
            ram: None,
            no_ram: None,
        };
        assert!(still_there(&lane).is_ok() && locked(&dir).is_none());
        fs::rename(&dir, home.path().join("aside")).expect("a prune");
        assert!(still_there(&lane).is_err());
        fs::create_dir(&dir).expect("another lane");
        let _other = locked(&dir).expect("its lock");
        assert!(still_there(&lane).is_err());
    }
}
