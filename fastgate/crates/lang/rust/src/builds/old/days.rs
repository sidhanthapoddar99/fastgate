//! A lane ages only on days when it actually built something. The same
//! successful Cargo call can keep units that Cargo found fresh and never wrote.

use fastgate_base::fs::{atomic, flock, regular};
use fastgate_base::time::now_ms;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub(in crate::builds) const FILE: &str = "building-days.json";
const DAY: u64 = 86_400_000;
const LATER: u64 = 5;

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Days {
    calendar: u64,
    day: u64,
    /// Path below the lane's build folder, last building day and crate name.
    units: BTreeMap<PathBuf, (u64, String)>,
}

impl Days {
    pub(super) fn load(lane: &Path) -> Option<Self> {
        let bytes = regular::read(&lane.join(FILE), 16 << 20).ok()??;
        let record: Self = serde_json::from_slice(&bytes).ok()?;
        (record.day > 0
            && record.day <= record.calendar
            && record
                .units
                .iter()
                .all(|(path, (last, _))| unit_key(path) && (1..=record.day).contains(last)))
        .then_some(record)
    }

    pub(super) fn save(&self, lane: &Path) -> bool {
        let Ok(data) = serde_json::to_vec(self) else {
            return false;
        };
        atomic::write_unflushed(&lane.join(FILE), &data).is_ok()
    }

    pub(super) fn update(
        &mut self,
        calendar: u64,
        compiled: bool,
        named: BTreeMap<PathBuf, String>,
    ) -> bool {
        let advance = compiled && calendar > self.calendar;
        if advance {
            self.calendar = calendar;
            self.day = self.day.saturating_add(1);
        }
        if self.day == 0 {
            return false;
        }
        let mut changed = advance;
        for (path, name) in named {
            if self
                .units
                .get(&path)
                .is_none_or(|(day, old)| *day != self.day || *old != name)
            {
                self.units.insert(path, (self.day, name));
                changed = true;
            }
        }
        changed
    }

    pub(super) fn old(&self, path: &Path) -> bool {
        self.units
            .get(path)
            .is_some_and(|(last, _)| self.day.saturating_sub(*last) >= LATER)
    }

    fn keep(&self, profile: &Path) -> Option<BTreeMap<&str, usize>> {
        let mut keep = BTreeMap::new();
        for (path, (_, name)) in &self.units {
            if !path.starts_with(profile) || name.is_empty() {
                continue;
            }
            if name == "?" && !self.old(path) {
                return None;
            }
            let count = keep.entry(name.as_str()).or_default();
            *count += usize::from(!self.old(path));
        }
        (self.day > LATER).then_some(keep)
    }

    pub(super) fn learn(&mut self, path: &Path) -> bool {
        if self.units.contains_key(path) {
            return false;
        }
        self.units
            .insert(path.to_owned(), (self.day, "?".to_owned()));
        true
    }

    pub(super) fn expired(
        &self,
        profile: &Path,
        mut versions: Vec<super::versions::Version>,
    ) -> Vec<PathBuf> {
        let Some(mut keep) = self.keep(profile) else {
            return Vec::new();
        };
        versions.sort_by_key(|version| std::cmp::Reverse(version.written));
        versions
            .into_iter()
            .filter_map(|version| {
                let left = keep.get_mut(version.krate.as_str())?;
                if *left == 0 {
                    return Some(version.path);
                }
                *left -= 1;
                None
            })
            .collect()
    }

    pub(super) fn prune(&mut self, profile: &Path, build: &Path) -> bool {
        let before = self.units.len();
        let day = self.day;
        self.units.retain(|path, (last, _)| {
            !path.starts_with(profile)
                || day.saturating_sub(*last) < LATER
                || build.join(path).try_exists().unwrap_or(true)
        });
        self.units.len() < before
    }
}

/// The lane lock excludes other runs, but workers in a run can finish together.
pub(crate) fn record(lane: &Path, compiled: bool, named: BTreeMap<PathBuf, String>) {
    if named.is_empty() {
        return;
    }
    let lock = flock::open_lock_file(&lane.join("building-days.lock"));
    let Ok(_held) = lock.and_then(flock::FileLock::exclusive) else {
        return;
    };
    let mut days = Days::load(lane).unwrap_or_default();
    if days.update(now_ms() / DAY, compiled, named) && !days.save(lane) {
        // A missing record gives every unit a new grace period.
        let _ = std::fs::remove_file(lane.join(FILE));
    }
}

/// Only Cargo's single-directory layout lets us retire a whole unit at once.
pub(crate) fn unit_key(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let mut parts = path.components();
    matches!(parts.clone().count(), 4 | 5)
        && parts.all(|part| matches!(part, std::path::Component::Normal(_)))
        && path
            .ancestors()
            .nth(2)
            .is_some_and(|dir| dir.ends_with("build"))
        && name.len() == 16
        && name.bytes().all(|byte| byte.is_ascii_hexdigit())
}
