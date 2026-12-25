//! `at-once`: how many tests may use a service at the same time, counted over all groups and runs
//! that share it. A place is a locked file beside the service's data, so a killed run gives its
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
    let refused = "a place of a service is no plain file";
    for place in 0..number {
        let file = open_private_lock(&folder.join(place.to_string()), refused)
            .map_err(|_| "cannot look for a place at a service")?;
        if let Ok(lock) = FileLock::try_exclusive(file) {
            return Ok(Some(lock));
        }
    }
    Ok(None)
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
}
