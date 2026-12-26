//! Over all groups and runs, each test holds a service place before it asks for a copy.
//! Copies made ahead and copies being cleaned up share the stock. In all, at most
//! `at-once` + min(`at-once`, cores) copies can live at once, or twice the cores without
//! `at-once`. A killed run gives its places back because each is a locked file.
use fastgate_base::{
    fs::flock::{FileLock, open_private_lock},
    sync::lock,
};
use fastgate_workspace::config::keys::service::ServiceDef;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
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
            Some((folder.join("places"), capacity(service))),
            service.group_at_once.map(|n| own(n.get())),
        ];
        let limits: Vec<_> = limits.into_iter().flatten().collect();
        for (folder, _) in &limits {
            std::fs::create_dir_all(folder).map_err(|_| "cannot make the places of a service")?;
        }
        Ok(Self(limits))
    }

    /// Copies waiting for a test or for cleanup share one stock.
    pub(super) fn stock(folder: &Path, service: &ServiceDef) -> Result<Arc<Stock>, String> {
        let number = capacity(service).min(cores());
        let folder = folder.join("places-of-unused-copies");
        std::fs::create_dir_all(&folder).map_err(|_| "cannot make the places of a service")?;
        Ok(Arc::new(Stock {
            folder,
            free: Mutex::new((0..number).rev().collect()),
        }))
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

/// Never probe files this shelf already holds. Try the place just returned first.
/// The file lock still decides between groups and runs.
pub(super) struct Stock {
    folder: PathBuf,
    free: Mutex<Vec<u32>>,
}

pub(super) struct StockPlace {
    stock: Arc<Stock>,
    number: u32,
    held: Option<FileLock>,
}

impl Drop for StockPlace {
    fn drop(&mut self) {
        drop(self.held.take());
        lock(&self.stock.free).push(self.number);
    }
}

impl Stock {
    pub(super) fn one_now(self: &Arc<Self>) -> Result<Option<StockPlace>, String> {
        let mut place = None;
        self.claim(1, |held| place = Some(held))?;
        Ok(place)
    }

    pub(super) fn free_now(self: &Arc<Self>, most: u32) -> Result<Vec<StockPlace>, String> {
        let mut held = Vec::new();
        self.claim(most, |place| held.push(place))?;
        Ok(held)
    }

    fn claim(
        self: &Arc<Self>,
        mut left: u32,
        mut keep: impl FnMut(StockPlace),
    ) -> Result<(), String> {
        if left == 0 {
            return Ok(());
        }
        let mut free = lock(&self.free);
        for index in (0..free.len()).rev() {
            if let Some(file) = at(&self.folder, free[index])? {
                keep(StockPlace {
                    stock: self.clone(),
                    number: free.swap_remove(index),
                    held: Some(file),
                });
                left -= 1;
                if left == 0 {
                    break;
                }
            }
        }
        Ok(())
    }
}

fn cores() -> u32 {
    u32::try_from(fastgate_base::threads::own_or_one()).unwrap_or(u32::MAX)
}

fn capacity(service: &ServiceDef) -> u32 {
    service.at_once.map_or_else(cores, |n| n.get())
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
