//! How a run waits for a busy lane, and when the project gets one more.
//!
//! One more lane costs the time of a first fill, and the disk's space for good. So it comes once the
//! project's runs waited that long for the lanes it has: all their waits of the last week count
//! together, up to the last fill, because that one answered the waits before it. It also needs room
//! for the build beside the ones that run, or the fill would only take the place of a warm build.
//! Until then a run waits, and one lane is filled at a time.
//!
//! In a lane that others filled, a checkout that comes there for the first time builds its own crates
//! again. So while another run has the lanes that it knows, it takes a free one that it does not know
//! only once its own waits cost as much as that build, which is what its first one took elsewhere.

use super::{
    COLD, Checkout, Held, KEY, LOCK, Lanes, WAITS, WRAPPER, changed, locked, own_dir, read, write,
};
use crate::builds::lane::key::Key;
use fastgate_base::fs::flock::{FileLock, open_lock_file};
use fastgate_base::fs::{atomic, upkeep};
use fastgate_base::time::{millis, now_ms, unix_ms};
use fastgate_run::placement::Lane;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The most lanes one project has.
const MOST: u32 = 4;
/// The longest a run waits for a lane, whatever the lanes' records say.
const LONGEST_WAIT: Duration = Duration::from_secs(15 * 60);
const POLL: Duration = Duration::from_millis(50);
/// How long a run that waits goes without a new look at the lanes' records, or at the room for its
/// build when it could fill one more lane.
const ASK_AGAIN: Duration = Duration::from_secs(1);
/// A wait counts for this long. What happened before says little about how many work here now.
const COUNTS_MS: u64 = 7 * upkeep::DAY_MS;

/// How long the builds in a lane took until one succeeded, and whether one has. Until then the
/// lane is being filled.
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
struct Cold {
    ms: u64,
    filled: bool,
}

/// When a run began to wait and when that ended, in milliseconds of Unix time.
type Wait = (u64, u64);

/// Asked before each pause of a run that waits, with the lane that has been busy longest, the run
/// in it, for how many milliseconds, and how many this run waits in all at most. No ends the wait.
pub type GoOn<'a> = &'a mut dyn FnMut(u32, String, u64, u64) -> bool;

impl Lanes {
    /// Takes a lane that `checkout` knows, and waits while other runs have them. It takes a free one
    /// that it does not know once its own waits have paid for that. When none is free, it fills one
    /// more once the project's waits have paid for that. Both need `room` for the build now.
    /// Otherwise it goes on waiting, until `limit` or the longest wait. It waits for no lane whose
    /// key it does not agree with.
    pub fn take(
        &self,
        checkout: &Checkout,
        limit: Instant,
        room: &dyn Fn() -> bool,
        go_on: GoOn<'_>,
    ) -> Result<Held, String> {
        let (began, mut waited_for) = (now_ms(), None);
        let held = self.wait(
            checkout,
            (began, limit),
            room,
            &mut |lane, run, held, most| {
                waited_for = Some(lane);
                go_on(lane, run, held, most)
            },
        );
        if let Some(lane) = waited_for {
            // One that is not kept only makes the next lane come later.
            let wait = (began, now_ms());
            let _ = keep(&self.dir(lane), wait);
            if let Ok(held) = &held {
                let _ = keep(&own_dir(&held.lane.dir, &held.lane.id), wait);
            }
        }
        held
    }

    fn wait(
        &self,
        checkout: &Checkout,
        (since, limit): (u64, Instant),
        room: &dyn Fn() -> bool,
        go_on: GoOn<'_>,
    ) -> Result<Held, String> {
        let began = Instant::now();
        let longest = began + LONGEST_WAIT;
        let last = limit.min(longest);
        let (mut look, mut ask, mut fills, mut moves) = (began, began, longest, longest);
        let mut others = BTreeMap::new();
        loop {
            let (now, numbers) = (Instant::now(), self.numbers());
            let looks = now >= look;
            if looks {
                look = now + ASK_AGAIN;
                let key = |n| read::<Key>(&self.dir(n).join(KEY));
                let differs = |&n: &u32| Some((n, key(n)?.agrees(&checkout.key).err()?));
                others = numbers.iter().filter_map(differs).collect();
            }
            let mut fit = numbers.clone();
            fit.retain(|number| !others.contains_key(number));
            if let Some(held) = self.free_of(checkout, &fit)? {
                return Ok(held);
            }
            let known = self.known(checkout, &fit);
            if looks {
                let at =
                    |left: Option<Duration>| left.map_or(longest, |left| longest.min(now + left));
                fills = at(self.pays_in(&numbers, &fit, since));
                moves = at(self.moves_in(&checkout.id, &fit, since));
            }
            if now >= ask && now < limit {
                ask = now + ASK_AGAIN;
                // Other runs have those that it knows.
                let free = known.len() < fit.len()
                    && fit
                        .iter()
                        .any(|&number| locked(&self.dir(number)).is_some());
                let pays = if free {
                    now >= moves
                } else {
                    let more = !others.is_empty() || unused(&numbers).is_some();
                    more && (fit.is_empty() || now >= fills)
                };
                if pays && (fit.is_empty() || room()) {
                    let held = if free {
                        self.first_free(checkout, &fit)?
                    } else {
                        self.fill(&numbers, &others, checkout)?
                    };
                    if let Some(held) = held {
                        return Ok(held);
                    }
                }
            }
            if now >= last {
                // A build of all its crates there costs no more than one in its own folder.
                if let Some(held) = self.first_free(checkout, &fit)? {
                    return Ok(held);
                }
                let waited = fastgate_base::format::duration(millis(now - began));
                return Err(format!("every build lane stayed busy for {waited}"));
            }
            let (lane, run, held) = self.busy(if fit.is_empty() { &numbers } else { &known });
            if !go_on(lane, run, held, millis(last - began)) {
                return Err("the run was interrupted".into());
            }
            std::thread::sleep(POLL);
        }
    }

    /// In how long the waits for the lanes `fit`, with the one of a run that waits `since` then, will
    /// have taken as long as filling one more, which is the longest time that a first fill took.
    /// `None` while one of them is being filled: its builds may be all that is waited for.
    fn pays_in(&self, numbers: &[u32], fit: &[u32], since: u64) -> Option<Duration> {
        let filled = fit.iter().map(|&number| Some(self.filled(number)?.1));
        let last = filled.collect::<Option<Vec<u64>>>()?.into_iter().max()?;
        let costs = numbers.iter().filter_map(|&number| self.filled(number));
        let cost = costs.map(|(took, _)| took).max()?;
        let waits = fit.iter().flat_map(|&number| waits(&self.dir(number)));
        Some(left(cost, last, waits, since))
    }

    /// In how long the waits of the checkout `id` since it last came to a lane that it did not know,
    /// with the one of its run that waits `since` then, will have taken as long as the build of its
    /// own crates in one more of the lanes `fit`. That is what its first build took where others had
    /// filled the lane, or else as long as a fill. `None` when it knows none of them.
    fn moves_in(&self, id: &str, fit: &[u32], since: u64) -> Option<Duration> {
        let own = fit.iter().map(|&number| own_dir(&self.dir(number), id));
        let own: Vec<PathBuf> = own.collect();
        let last = own.iter().filter_map(|own| came(own)).max()?;
        let colds = own.iter().filter_map(|own| read::<Cold>(&own.join(COLD)));
        let took = colds.filter(|cold| cold.filled).map(|cold| cold.ms).max();
        let filled = || fit.iter().filter_map(|&number| self.filled(number));
        let cost = took.or_else(|| filled().map(|(took, _)| took).max())?;
        Some(left(
            cost,
            last,
            own.iter().flat_map(|own| waits(own)),
            since,
        ))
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
        if let Some(new) = unused(numbers) {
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

    /// How long filling lane `number` took and when that ended, both in milliseconds, or `None` when
    /// it is not filled.
    fn filled(&self, number: u32) -> Option<(u64, u64)> {
        let path = self.dir(number).join(COLD);
        let cold: Cold = read(&path)?;
        let ended = fs::metadata(&path).ok()?.modified().ok()?;
        cold.filled.then_some((cold.ms, unix_ms(ended)?))
    }

    /// The lane that has been busy longest, the run in it, and for how many milliseconds.
    fn busy(&self, numbers: &[u32]) -> (u32, String, u64) {
        let used = |&n: &u32| (self.used_at(n).unwrap_or(u64::MAX), n);
        let (since, lane) = numbers.iter().map(used).min().unwrap_or_default();
        let run = fs::read_to_string(self.dir(lane).join(LOCK)).unwrap_or_default();
        (lane, run, now_ms().saturating_sub(since))
    }

    /// The bytes of the largest lane, which is about what one more needs.
    pub fn largest(&self) -> u64 {
        let sizes = self.dirs().into_iter().map(|dir| upkeep::bytes(&dir));
        sizes.max().unwrap_or(0)
    }
}

/// The number that one more lane beside `numbers` gets, or `None` when the project has the most.
fn unused(numbers: &[u32]) -> Option<u32> {
    (1..=MOST).find(|number| !numbers.contains(number))
}

/// How much longer runs must wait until the `waits` of the last week that lie after `from`, with the
/// one since `since`, take `cost` milliseconds.
fn left(cost: u64, from: u64, waits: impl Iterator<Item = Wait>, since: u64) -> Duration {
    let now = now_ms();
    let from = from.max(now.saturating_sub(COUNTS_MS));
    let waited: u64 = waits
        .chain([(since, now)])
        .map(|(began, ended)| ended.saturating_sub(began.max(from)))
        .sum();
    Duration::from_millis(cost.saturating_sub(waited))
}

/// When the checkout whose folder in a lane is `own` first took that lane.
fn came(own: &Path) -> Option<u64> {
    let link = fs::symlink_metadata(own.join(WRAPPER)).ok()?;
    unix_ms(link.modified().ok()?)
}

/// The waits for the lane at `dir`. One that is being written now counts at the next look.
fn waits(dir: &Path) -> Vec<Wait> {
    read(&dir.join(WAITS)).unwrap_or_default()
}

/// Adds `wait` to those for the lane at `dir`, and drops the ones that no longer count.
fn keep(dir: &Path, wait: Wait) -> io::Result<()> {
    let lock = FileLock::exclusive(open_lock_file(&dir.join(WAITS))?)?;
    let (mut file, mut text) = (lock.file(), String::new());
    file.read_to_string(&mut text)?;
    let mut waits: Vec<Wait> = serde_json::from_str(&text).unwrap_or_default();
    waits.retain(|(_, ended)| *ended >= now_ms().saturating_sub(COUNTS_MS));
    waits.push(wait);
    file.set_len(0)?;
    file.rewind()?;
    file.write_all(&serde_json::to_vec(&waits)?)
}

/// Adds a build that `took` this long to the time that filling `lane` took, until one succeeds. In a
/// lane that was full when the checkout first took it, it counts for the checkout's own crates.
pub(crate) fn built(lane: &Lane, took: Duration, passed: bool) {
    let mut path = lane.dir.join(COLD);
    if read::<Cold>(&path).is_some_and(|cold| cold.filled) {
        let own = own_dir(&lane.dir, &lane.id);
        if came(&own) <= changed(&path) {
            return;
        }
        path = own.join(COLD);
    }
    let cold: Cold = read(&path).unwrap_or_default();
    if !cold.filled {
        let (ms, filled) = (cold.ms.saturating_add(millis(took)), passed);
        let _ = write(&path, &Cold { ms, filled });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builds::lane::reasons::Crates;
    use fastgate_base::{fs::link::symlink, test_wait::once};
    use std::cell::Cell;
    use std::collections::BTreeSet;
    use std::time::UNIX_EPOCH;

    const MINUTE: u64 = 60 * 1000;
    const DAY: u64 = upkeep::DAY_MS;

    /// A project whose first lane was filled `ago`, which took a hundred minutes.
    fn project(ago: u64) -> (tempfile::TempDir, Lanes) {
        let home = tempfile::tempdir().expect("a home");
        let lanes = Lanes::at(home.path().to_owned());
        fill(&lanes, 1, Some(ago));
        (home, lanes)
    }

    fn fill(lanes: &Lanes, number: u32, ago: Option<u64>) {
        let dir = lanes.dir(number);
        fs::create_dir_all(&dir).expect("a lane");
        let (path, filled) = (dir.join(COLD), ago.is_some());
        let ms = 100 * MINUTE;
        write(&path, &Cold { ms, filled }).expect("its record");
        let then = UNIX_EPOCH + Duration::from_millis(now_ms() - ago.unwrap_or(0));
        let file = fs::File::options().append(true).open(path).expect("record");
        file.set_modified(then).expect("a time");
    }

    /// A wait of so many `minutes` that ended `ago`.
    fn waited(minutes: u64, ago: u64) -> Wait {
        let ended = now_ms() - ago;
        (ended - minutes * MINUTE, ended)
    }

    /// In how many minutes one more lane pays for a run that begins to wait now.
    fn left(lanes: &Lanes, numbers: &[u32]) -> Option<u64> {
        let left = lanes.pays_in(numbers, numbers, now_ms())?;
        Some((left + Duration::from_secs(30)).as_secs() / 60)
    }

    #[test]
    fn the_waits_of_a_week_add_up_to_what_a_first_fill_costs() {
        let (_home, lanes) = project(30 * DAY);
        assert_eq!(left(&lanes, &[1]), Some(100));
        for (minutes, ago) in [(90, 8 * DAY), (30, 6 * DAY), (20, DAY)] {
            keep(&lanes.dir(1), waited(minutes, ago)).expect("kept");
        }
        assert_eq!(left(&lanes, &[1]), Some(50));
        // The one that is waiting counts with them.
        let mine = lanes.pays_in(&[1], &[1], now_ms() - 40 * MINUTE);
        assert_eq!(mine.map(|left| left.as_secs().div_ceil(60)), Some(10));
        keep(&lanes.dir(1), waited(60, 0)).expect("kept");
        assert_eq!(left(&lanes, &[1]), Some(0));
        // What no longer counts is not kept either.
        assert_eq!(waits(&lanes.dir(1)).len(), 3);
    }

    #[test]
    fn a_fill_answers_the_waits_before_it() {
        let (_home, lanes) = project(30 * DAY);
        keep(&lanes.dir(1), waited(500, 2 * DAY)).expect("kept");
        assert_eq!(left(&lanes, &[1]), Some(0));
        fill(&lanes, 2, None);
        assert_eq!(left(&lanes, &[1, 2]), None, "one lane is filled at a time");
        fill(&lanes, 2, Some(DAY));
        assert_eq!(left(&lanes, &[1, 2]), Some(100));
        // Only what lies after the fill counts of a wait that spans it.
        keep(&lanes.dir(2), waited(200, DAY - 25 * MINUTE)).expect("kept");
        assert_eq!(left(&lanes, &[1, 2]), Some(75));
    }

    /// Whether there is room takes a look at the whole queue, so a run does not ask in vain.
    #[test]
    fn only_a_run_that_can_fill_a_lane_asks_for_room() {
        let (home, lanes) = project(DAY);
        let checkout = Checkout {
            root: home.path().to_owned(),
            workspace: home.path().to_owned(),
            id: "id".into(),
            crates: Crates {
                own: BTreeSet::new(),
                outside: BTreeSet::new(),
            },
            key: Key::default(),
            run: "run".into(),
        };
        let asked = |numbers: u32| {
            let held = (1..=numbers).map(|number| {
                fill(&lanes, number, Some(DAY));
                keep(&lanes.dir(number), waited(100, 0)).expect("kept");
                // A program that another test starts can hold the lock of the lane a moment longer.
                once(|| locked(&lanes.dir(number)).ok_or("a run to have the lane"))
            });
            let held: Vec<_> = held.collect();
            let asked = Cell::new(0);
            let room = || {
                asked.set(asked.get() + 1);
                false
            };
            let soon = Instant::now() + Duration::from_millis(200);
            let none = lanes.take(&checkout, soon, &room, &mut |_, _, _, _| true);
            assert!(none.is_err(), "{} lanes are busy", held.len());
            asked.get()
        };
        assert_eq!(asked(MOST - 1), 1);
        assert_eq!(asked(MOST), 0);
    }

    /// Whoever filled the lanes paid for the outside crates too, which the checkout does not build.
    #[test]
    fn a_checkout_moves_when_its_own_waits_cost_as_much_as_its_own_crates() {
        let (_home, lanes) = project(30 * DAY);
        fill(&lanes, 2, Some(29 * DAY));
        let own = |number| own_dir(&lanes.dir(number), "one");
        let comes_to = |number| {
            fs::create_dir_all(own(number)).expect("its folder");
            symlink(Path::new("/usr/bin/env"), &own(number).join(WRAPPER)).expect("its link");
        };
        let left = |minutes: u64| {
            let left = lanes.moves_in("one", &[1, 2], now_ms() - minutes * MINUTE);
            left.map(|left| (left + Duration::from_secs(30)).as_secs() / 60)
        };
        assert_eq!(left(0), None, "it knows no lane");
        comes_to(1);
        // The waits of others, and those before it came.
        keep(&lanes.dir(1), waited(90, 0)).expect("kept");
        keep(&own(1), waited(90, 0)).expect("kept");
        assert_eq!(left(0), Some(100), "nobody knows what its crates take");
        let took = |lane, minutes, passed| {
            let (dir, id) = (lanes.dir(lane), "one".into());
            let (name, lock) = (String::new(), (0, 0));
            let lane = Lane {
                dir,
                id,
                name,
                lock,
                ram: None,
                no_ram: None,
            };
            built(&lane, Duration::from_millis(minutes * MINUTE), passed);
        };
        took(1, 5, false);
        assert_eq!(left(0), Some(100), "that build failed");
        took(1, 15, true);
        took(1, 1, true);
        assert_eq!(left(0), Some(20));
    }

    #[test]
    fn the_run_that_fills_a_lane_does_not_say_what_its_own_crates_take() {
        let (_home, lanes) = project(DAY);
        let dir = lanes.dir(1);
        fs::remove_file(dir.join(COLD)).expect("not filled");
        fs::create_dir_all(own_dir(&dir, "one")).expect("its folder");
        let link = own_dir(&dir, "one").join(WRAPPER);
        symlink(Path::new("/usr/bin/env"), &link).expect("its link");
        let (name, id, lock) = (String::new(), "one".into(), (0, 0));
        let lane = Lane {
            dir,
            id,
            name,
            lock,
            ram: None,
            no_ram: None,
        };
        std::thread::sleep(Duration::from_millis(20));
        built(&lane, Duration::from_secs(60), true);
        built(&lane, Duration::from_secs(1), true);
        assert_eq!(lanes.filled(1).map(|(took, _)| took), Some(60_000));
        assert!(!own_dir(&lane.dir, "one").join(COLD).exists());
    }

    #[test]
    fn waits_that_end_together_are_all_kept() {
        let (_home, lanes) = project(DAY);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| keep(&lanes.dir(1), waited(1, 0)).expect("kept"));
            }
        });
        assert_eq!(waits(&lanes.dir(1)).len(), 8);
    }
}
