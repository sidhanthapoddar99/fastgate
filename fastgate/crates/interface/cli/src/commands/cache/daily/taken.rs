//! What takes the space of a disk that stops a run, as far as fastgate knows: its own folder of each
//! project, and the build folders of the checkouts that it ran in.

use super::super::old_builds::{Also, Builds};
use super::{Day, by_days, project_folders};
use fastgate_base::amount::DiskFloor;
use fastgate_base::format;
use fastgate_base::fs::upkeep::{How, Look};
use fastgate_base::time::now_ms;
use fastgate_lang_rust::builds::old::folder_bytes;
use fastgate_queue::disk::{Space, stopped::Taken};
use fastgate_store::{Area, Home};
use fastgate_workspace::config::load_global;
use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long a run that a disk stops looks for what fills it.
const PATIENCE: Duration = Duration::from_secs(3);
/// How many of the largest the message names.
const NAMED: usize = 3;

struct User {
    bytes: u64,
    path: PathBuf,
    /// Whether it is a project's folder in the home.
    is_own: bool,
}

/// What takes the most on the disks of the paths `low`. What nobody measured yet and the time does
/// not reach is left out.
pub(crate) fn of_disks(home: &Home, low: &[PathBuf]) -> Taken {
    let until = Instant::now() + PATIENCE;
    let disks: BTreeSet<u64> = low.iter().filter_map(|path| disk(path)).collect();
    let is_low = |path: &Path| disk(path).is_some_and(|disk| disks.contains(&disk));
    let (cache, day) = (home.path(Area::Cache), Day::read(home));
    let mut users = of_checkouts(&day, until, &is_low);
    if is_low(&cache) {
        let own = project_folders(&cache).into_iter();
        users.extend(own.filter_map(|path| {
            Some(User {
                bytes: folder_bytes(&path, Some(until))?,
                path,
                is_own: true,
            })
        }));
    }
    users.retain(|user| user.bytes > 0);
    users.sort_by_key(|user| Reverse(user.bytes));
    users.truncate(NAMED);
    let most = users
        .iter()
        .map(|it| format!("{} in {}", format::bytes(it.bytes), it.path.display()));
    Taken {
        most: most.collect(),
        // A build folder in a checkout can be somebody's warm builds, so it is only named.
        frees: users
            .iter()
            .filter(|user| user.is_own)
            .find_map(|user| prune(home, &day, &user.path)),
    }
}

/// The disk that `path` is on, or `None` when it cannot be read or is in RAM.
fn disk(path: &Path) -> Option<u64> {
    let space = Space::read(path, DiskFloor::NORMAL).ok()??;
    Some(space.filesystem_device)
}

/// The build folders in the checkouts. The look after an answer wrote most of the sizes down.
fn of_checkouts(day: &Day, until: Instant, is_low: &dyn Fn(&Path) -> bool) -> Vec<User> {
    let known = day.sizes.values().flat_map(|checkout| checkout.folders());
    let there = known.filter(|(path, _)| path.is_dir() && is_low(path));
    let sized = there.filter_map(|(path, bytes)| {
        Some(User {
            bytes: bytes.or_else(|| folder_bytes(path, Some(until)))?,
            path: path.to_owned(),
            is_own: false,
        })
    });
    sized.collect()
}

/// The prune, when it takes something of the project in the `cache` folder `project`. The run freed
/// that itself already, unless the settings turn the clean-up off.
fn prune(home: &Home, day: &Day, project: &Path) -> Option<String> {
    let set = load_global(home.root()).ok()?.global.retention;
    let look = (now_ms(), by_days::kept(&set));
    let notes = day.folders.clone();
    let mut look = Look::new(&home.path(Area::Cache), How::Preview, notes, look);
    let frees = Builds::at(project).prunes(Also::LanesAndOlder, &mut look);
    frees.then(|| "fastgate cache prune --apply".to_owned())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    /// A home with a build lane of a project, and a checkout with Cargo's build folder, whose size a
    /// look wrote down as `known`.
    fn case(known: Option<u64>) -> (tempfile::TempDir, Home, PathBuf) {
        let dir = tempfile::tempdir().expect("a folder");
        let home = Home::fixture(dir.path().join("home"));
        let lane = home.path(Area::Cache).join("demo/lanes/1");
        fs::create_dir_all(&lane).expect("a build lane");
        fs::write(lane.join("lock"), "").expect("its lock");
        fs::write(lane.join("object"), vec![b'x'; 2048]).expect("an object");
        let target = dir.path().join("my app/target");
        fs::create_dir_all(&target).expect("a build folder");
        fs::write(target.join("object"), vec![b'x'; 1024]).expect("an object");
        let mut turn = super::super::Turn::take(&home, true).expect("a turn");
        let folder = target.to_string_lossy();
        let mut checkout = json!({"at": 0, "warned": 0, "stamps": {&*folder: ""}});
        if let Some(bytes) = known {
            checkout["bytes"] = json!({&*folder: bytes});
        }
        let checkout = serde_json::from_value(checkout).expect("what a look writes");
        turn.day.sizes.insert("my app".into(), checkout);
        assert!(turn.write());
        (dir, home, target)
    }

    /// The test folder may be in RAM, where nothing counts as a disk.
    fn taken(home: &Home, dir: &Path) -> Option<Taken> {
        disk(dir)?;
        Some(of_disks(home, &[dir.to_owned()]))
    }

    #[test]
    fn the_largest_comes_first_and_no_command_removes_the_builds_of_a_checkout() {
        let (dir, home, target) = case(Some(5 << 30));
        let Some(taken) = taken(&home, dir.path()) else {
            return;
        };
        let demo = home.path(Area::Cache).join("demo");
        let most = [
            format!("5.0 GiB in {}", target.display()),
            format!("2.0 KiB in {}", demo.display()),
        ];
        assert_eq!(taken.most, most, "the size that was written down counts");
        let prune = "fastgate cache prune --apply";
        assert_eq!(taken.frees.as_deref(), Some(prune), "it frees the home");
    }

    #[test]
    fn a_size_that_nobody_wrote_down_is_measured_and_the_prune_frees_the_home() {
        let (dir, home, target) = case(None);
        let Some(taken) = taken(&home, dir.path()) else {
            return;
        };
        let small = format!("1.0 KiB in {}", target.display());
        assert_eq!(taken.most.get(1), Some(&small), "{taken:?}");
        let prune = "fastgate cache prune --apply";
        assert_eq!(taken.frees.as_deref(), Some(prune));
    }

    /// Nothing there helps the disk that is full.
    #[test]
    fn what_lies_on_another_disk_is_not_named() {
        let (_dir, home, _target) = case(Some(5 << 30));
        let taken = of_disks(&home, &[PathBuf::from("/proc")]);
        assert!(taken.most.is_empty() && taken.frees.is_none(), "{taken:?}");
    }
}
