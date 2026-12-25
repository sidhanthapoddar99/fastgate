//! `at-once`: how many tests may use a service at the same time, counted over all groups and runs
//! that share it, and how many unused copies of it there may be. A place is a locked file beside the service's data, so a killed run gives its
//! places back.
use fastgate_base::fs::flock::{FileLock, open_private_lock};
use fastgate_workspace::config::keys::service::ServiceDef;
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const LOOK_AGAIN: Duration = Duration::from_millis(5);

/// The places of one service that a test of one group needs.
pub(super) struct Places(Vec<(PathBuf, u32)>);

impl Places {
    /// The places in `folder`, the service's data, for the tests of the group `target`.
    pub(super) fn new(folder: &Path, service: &ServiceDef, target: &str) -> Result<Self, String> {
        let own = |number| (folder.join("places-of-each-group").join(target), number);
        let limits = [
            service.at_once.map(|n| (folder.join("places"), n.get())),
            service.group_at_once.map(|n| own(n.get())),
        ];
        let limits: Vec<_> = limits.into_iter().flatten().collect();
        for (folder, _) in &limits {
            std::fs::create_dir_all(folder).map_err(|_| "cannot make the places of a service")?;
        }
        Ok(Self(limits))
    }

    /// The places in `folder` for copies that no test has taken yet. More of them than tests can start
    /// at one moment on this computer only take the service's room.
    pub(super) fn stock(folder: &Path, service: &ServiceDef) -> Result<Self, String> {
        let threads = u32::try_from(fastgate_base::threads::own_or_one()).unwrap_or(u32::MAX);
        let number = service.at_once.map_or(threads, |n| n.get().min(threads));
        let folder = folder.join("places-of-unused-copies");
        std::fs::create_dir_all(&folder).map_err(|_| "cannot make the places of a service")?;
        Ok(Self(vec![(folder, number)]))
    }

    /// The places that are free now, `most` of them at most.
    pub(super) fn free_now(&self, most: u32) -> Result<Vec<FileLock>, String> {
        let mut held = Vec::new();
        for (folder, number) in &self.0 {
            for place in 0..*number {
                if held.len() >= most as usize {
                    break;
                }
                held.extend(at(folder, place)?);
            }
        }
        Ok(held)
    }

    /// One place of each kind, or `None` when `over` says that nobody waits any more.
    pub(super) fn take(
        &self,
        until: Instant,
        over: &dyn Fn() -> bool,
    ) -> Result<Option<Vec<FileLock>>, String> {
        let mut held = Vec::new();
        for (folder, number) in &self.0 {
            held.push(loop {
                if let Some(place) = free(folder, *number)? {
                    break place;
                }
                if over() || Instant::now() >= until {
                    return Ok(None);
                }
                std::thread::sleep(LOOK_AGAIN);
            });
        }
        Ok(Some(held))
    }
}

fn free(folder: &Path, number: u32) -> Result<Option<FileLock>, String> {
    for place in 0..number {
        if let Some(lock) = at(folder, place)? {
            return Ok(Some(lock));
        }
    }
    Ok(None)
}

fn at(folder: &Path, place: u32) -> Result<Option<FileLock>, String> {
    let refused = "a place of a service is no plain file";
    let file = open_private_lock(&folder.join(place.to_string()), refused)
        .map_err(|_| "cannot look for a place at a service")?;
    Ok(FileLock::try_exclusive(file).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::NonZeroU32;

    #[test]
    fn a_group_never_has_more_places_than_it_may() {
        let folder = tempfile::tempdir().unwrap();
        let service = ServiceDef {
            at_once: NonZeroU32::new(2),
            group_at_once: NonZeroU32::new(1),
            ..ServiceDef::default()
        };
        let of = |group| Places::new(folder.path(), &service, group).unwrap();
        let take = |places: &Places| places.take(Instant::now(), &|| true).unwrap();
        let (one, two, three) = (of("one"), of("two"), of("three"));
        let first = take(&one).expect("a free place");
        assert!(take(&one).is_none(), "its group has one place");
        let _second = take(&two).expect("the other place");
        assert!(take(&three).is_none(), "the service has two places");
        drop(first);
        assert!(take(&three).is_some());
    }

    /// Ten groups that build at once make no ten stocks.
    #[test]
    fn all_groups_share_one_stock_of_unused_copies() {
        let folder = tempfile::tempdir().unwrap();
        let service = ServiceDef {
            at_once: NonZeroU32::new(1),
            ..ServiceDef::default()
        };
        let of = || Places::stock(folder.path(), &service).unwrap();
        let (one, two) = (of(), of());
        let held = one.free_now(8).unwrap();
        assert_eq!(held.len(), 1, "no more than tests may use the service");
        assert!(two.free_now(8).unwrap().is_empty());
        drop(held);
        assert_eq!(two.free_now(8).unwrap().len(), 1);
    }
}
