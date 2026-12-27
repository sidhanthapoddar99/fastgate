//! The disks' counters, read at every document, and their wear, asked about once an hour.

use crate::doc::{DiskDay, DiskFolder, DiskView, DiskWear, Disks, OnDisks, Part};
use fastgate_analytics::commands::{self as kept, DiskReading, Today};
use fastgate_exec::disk::{self, Boot, Disk, Unread};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

/// Wear moves by a hundredth of a life, and asking starts a helper.
const WEAR_EVERY: Duration = Duration::from_secs(60 * 60);

type Wear = Result<DiskWear, Unread>;

#[derive(Default)]
pub(super) struct Reader {
    /// Each disk's last counter and when it was read.
    last: BTreeMap<String, (Instant, u64)>,
    wear: BTreeMap<String, (Instant, Wear)>,
}

/// What the store kept of the disks.
#[derive(Clone, Copy, Default)]
pub(super) struct Kept<'a> {
    pub days: &'a [kept::DiskDay],
    pub last: &'a [kept::Last],
    pub today: Option<&'a Today>,
}

impl Reader {
    /// The disks behind `folders`, each named by what it is.
    pub(super) fn get(
        &mut self,
        folders: &[(&str, Option<&Path>)],
        kept: Kept<'_>,
        now: Instant,
        at_ms: u64,
    ) -> Part<Disks> {
        let boot = match disk::boot() {
            Ok(boot) => boot,
            Err(why) => return Part::Unknown { why },
        };
        let mut found: BTreeMap<String, Disk> = BTreeMap::new();
        let folders = folders
            .iter()
            .filter_map(|(what, path)| Some((*what, (*path)?)))
            .map(|(what, path)| folder(what, path, &mut found))
            .collect();
        let disks = found
            .into_values()
            .map(|disk| self.view(disk, &boot, kept, (now, at_ms)))
            .collect();
        Part::Read(Disks {
            disks,
            folders,
            read_at_ms: at_ms,
        })
    }

    fn view(
        &mut self,
        disk: Disk,
        boot: &Boot,
        kept: Kept<'_>,
        (now, at_ms): (Instant, u64),
    ) -> DiskView {
        let before = self.last.insert(disk.id.clone(), (now, disk.written));
        let wear = self.wear(&disk, now, at_ms);
        DiskView {
            write_rate: before.and_then(|before| rate(before, (now, disk.written))),
            wear_fix: wear.as_ref().err().and_then(|unread| unread.fix.clone()),
            wear: match wear {
                Ok(wear) => Part::Read(wear),
                Err(unread) => Part::Unknown { why: unread.reason },
            },
            days: days(&disk, boot, kept, at_ms),
            name: disk.name,
            model: disk.model,
        }
    }

    fn wear(&mut self, disk: &Disk, now: Instant, at_ms: u64) -> Wear {
        if let Some((at, wear)) = self.wear.get(&disk.id)
            && now.saturating_duration_since(*at) < WEAR_EVERY
        {
            return wear.clone();
        }
        let wear = disk::wear(&disk.name).map(|wear| DiskWear {
            percent_used: wear.percent_used,
            written: wear.written,
            asked_at_ms: at_ms,
        });
        self.wear.insert(disk.id.clone(), (now, wear.clone()));
        wear
    }
}

/// Where `path` is, with its disks added to `found`.
fn folder(what: &str, path: &Path, found: &mut BTreeMap<String, Disk>) -> DiskFolder {
    let on = disk::behind(path).map(|disks| OnDisks {
        disks: disks
            .into_iter()
            .map(|disk| {
                let name = disk.name.clone();
                found.entry(disk.id.clone()).or_insert(disk);
                name
            })
            .collect(),
    });
    let space = disk::space(path).ok();
    DiskFolder {
        what: what.to_owned(),
        floor_bytes: None,
        level: None,
        on: Part::from_result(on),
        free: space.map(|space| space.free),
        total: space.map(|space| space.total),
    }
}

/// Bytes a second between two readings, or `None` when the counter went back.
fn rate((at, bytes): (Instant, u64), (now, counter): (Instant, u64)) -> Option<u64> {
    let seconds = now.saturating_duration_since(at).as_secs_f64();
    let wrote = counter.checked_sub(bytes)?;
    (seconds > 0.0).then(|| (wrote as f64 / seconds) as u64)
}

/// The disk's kept days, with today counted up to now. Nothing is kept before the first command,
/// so there are no days then.
fn days(disk: &Disk, boot: &Boot, kept: Kept<'_>, at_ms: u64) -> Vec<DiskDay> {
    let Some(today) = kept.today else {
        return Vec::new();
    };
    let time = |ms: u64| i64::try_from(ms).unwrap_or(i64::MAX);
    let mut days: Vec<&kept::DiskDay> = kept.days.iter().filter(|d| d.disk == disk.id).collect();
    let now = kept::so_far(
        kept.last.iter().find(|last| last.disk == disk.id),
        days.iter().copied().find(|day| day.day == today.day),
        today,
        &DiskReading {
            disk: disk.id.clone(),
            boot: boot.id.clone(),
            booted_ms: time(boot.at_ms),
            read_ms: time(at_ms),
            counter: disk.written,
        },
    );
    days.retain(|day| day.day != now.day);
    days.into_iter()
        .chain([&now])
        .map(|day| DiskDay {
            age: day.age,
            day: day.day.clone(),
            bytes: day.bytes,
            since_ms: day.since_ms,
            partial: day.partial,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: Duration = Duration::from_secs(60);

    #[test]
    fn a_speed_needs_two_readings_that_go_forward() {
        let at = Instant::now();
        assert_eq!(rate((at, 100), (at + MINUTE, 6_100)), Some(100));
        assert_eq!(rate((at, 100), (at, 100)), None);
        assert_eq!(rate((at, 100), (at + MINUTE, 99)), None, "counted again");
    }

    #[test]
    fn a_disks_wear_is_asked_again_only_after_an_hour() {
        let disk = Disk {
            id: "a".into(),
            name: "no-such-disk".into(),
            model: None,
            written: 0,
        };
        let mut reader = Reader::default();
        let at = Instant::now();
        let kept = DiskWear {
            percent_used: 3,
            written: 9,
            asked_at_ms: 1,
        };
        reader.wear.insert("a".into(), (at, Ok(kept.clone())));
        assert_eq!(reader.wear(&disk, at + MINUTE, 2), Ok(kept));
        assert!(reader.wear(&disk, at + WEAR_EVERY, 3).is_err());
    }

    #[test]
    fn today_stands_after_the_kept_days_and_other_disks_are_left_out() {
        let day = |disk: &str, day: &str| kept::DiskDay {
            age: 1,
            day: day.into(),
            disk: disk.into(),
            bytes: 500,
            since_ms: 0,
            partial: false,
        };
        let rows = [day("a", "d1"), day("z", "d1")];
        let last = [kept::Last {
            disk: "a".into(),
            day: "d1".into(),
            boot: "b".into(),
            counter: 900,
            read_ms: 10,
        }];
        let today = Today {
            day: "d2".into(),
            starts_ms: 15,
            ends_ms: 99,
        };
        let disk = Disk {
            id: "a".into(),
            name: "n".into(),
            model: None,
            written: 950,
        };
        let boot = Boot {
            id: "b".into(),
            at_ms: 1,
        };
        let kept = Kept {
            days: &rows,
            last: &last,
            today: Some(&today),
        };
        let days = days(&disk, &boot, kept, 20);
        let shown: Vec<_> = days.iter().map(|d| (d.day.as_str(), d.bytes)).collect();
        assert_eq!(shown, [("d1", 500), ("d2", 50)]);
    }
}
