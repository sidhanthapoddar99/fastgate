//! A service without `request` stands where its own commands put it: at a port, a name or a folder
//! that all its versions have in common. So its older versions end before a new one starts, and those
//! with other `args` too, because nothing says that these choose the place.
use super::super::recovery;
use super::{Entry, Grant};
use fastgate_base::fs::{flock::FileLock, regular};
use fastgate_exec::process::capture::Session;
use fastgate_exec::process::room::{Told, Wait};
use fastgate_queue::store::Circles;
use fastgate_run::session::{ResourceFault, ResourceGrant};
use fastgate_workspace::config::Loaded;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

const BESIDE: &str = "a run still uses another version of it, which has the same port, name or \
folder. Run again when that run has ended, or give the service a `request`, so each version gets \
its own";

/// Ends the other versions of `name`, and of the services that need it. One that a run still uses
/// ends when that run gives it back, and the answer is how long that took.
pub(super) fn end(
    grant: &Grant<'_>,
    name: &str,
    capture: &Arc<Session>,
    (until, stopped): (Instant, &dyn Fn() -> bool),
) -> Result<Duration, ResourceFault> {
    let store = grant.lease()?.store();
    let root = grant.home.root().to_str().ok_or("unknown resource home")?;
    let older = Older::of(grant, name);
    let shown = plain(grant.loaded.shown(name));
    let why = format!("a run uses `{shown}` in another version; `request` lets both run at once");
    let tell = |told: Told<'_>| grant.tells(told);
    let wait = RefCell::new(Wait::new(&tell));
    let waits = || {
        wait.borrow_mut().lacks(&why);
        stopped()
    };
    let late = || Instant::now() >= until;
    let mut waited = Duration::ZERO;
    loop {
        let inside = (capture.clone(), grant.stop_check()?);
        let over = || stopped() || late();
        let used = recovery::end_versions(store, root, older.find(root)?, inside, &over)?;
        let Some(id) = used.first() else {
            return Ok(waited);
        };
        let from = Instant::now();
        let returned = older.returned(root, id, until, &waits);
        waited += from.elapsed();
        if late() && !stopped() {
            return Err(BESIDE.into());
        }
        returned?;
    }
}

struct Older<'a> {
    grant: &'a Grant<'a>,
    /// What people call them, without the values of their `args`.
    names: BTreeSet<&'a str>,
    /// Its commands write into the checkout, so another checkout's version stands elsewhere.
    own_checkout: bool,
}

impl<'a> Older<'a> {
    fn of(grant: &'a Grant<'_>, name: &'a str) -> Self {
        let service = grant.loaded.service(name);
        Self {
            grant,
            names: with_dependents(grant.loaded, name),
            own_checkout: service.is_some_and(|service| !service.writes.is_empty()),
        }
    }

    /// Waits until nobody starts, ends or uses the service `id`.
    fn returned(
        &self,
        root: &str,
        id: &str,
        until: Instant,
        stopped: &dyn Fn() -> bool,
    ) -> Result<(), ResourceFault> {
        let lease = self.grant.lease()?;
        let store = lease.store();
        let run = fastgate_base::RunId::new(id).map_err(|why| why.cause)?;
        let file = regular::open(&store.lease_path(&run));
        if let Some(file) = file.map_err(|_| "cannot open service lease")? {
            let check = || match stopped() {
                true => Err("service wait cancelled".to_owned()),
                false => Ok(()),
            };
            FileLock::exclusive_until(file, until, check, |_| BESIDE.to_owned())?;
        }
        let home = self.grant.owner("generation/1")?.home;
        let (all, prefix) = (Entry::pin_prefix(&home, ""), Entry::pin_prefix(&home, id));
        store.wait_for_service_return(
            &lease.registration(),
            (&all, &prefix),
            until,
            &|owner| recovery::return_copies(store, root, &prefix, owner, stopped),
            (stopped, Circles::Outwaited),
        )
    }

    fn is(&self, entry: &Entry) -> bool {
        entry.kept.is_some() && self.names.contains(plain(&entry.name))
    }

    /// Their registrations, after those of the dead runs that still hold a copy of one.
    fn find(&self, root: &str) -> Result<recovery::Records, String> {
        let lease = self.grant.lease()?;
        let own = &lease.record().ticket.who;
        let records = lease
            .store()
            .abandoned_services_for(&Entry::home_prefix(root), |other| {
                other.ticket.who.project == own.project
                    && (!self.own_checkout || other.ticket.who.worktree == own.worktree)
            })
            .map_err(|why| why.cause)?;
        let has = |(who, keys): &recovery::Record, want: &dyn Fn(&Entry) -> bool| {
            keys.iter()
                .filter_map(|key| Entry::decode(key, root, who.run.as_str(), who.seq).ok()?)
                .any(|entry| want(&entry))
        };
        let (old, rest): (Vec<_>, Vec<_>) = records
            .into_iter()
            .partition(|record| has(record, &|entry| self.is(entry)));
        let ids: BTreeSet<_> = old.iter().map(|(who, _)| who.run.to_string()).collect();
        let pins = |entry: &Entry| {
            let pin = entry.pin.as_ref();
            pin.is_some_and(|pin| ids.contains(&pin.service))
        };
        let copies = rest.into_iter().filter(|record| has(record, &pins));
        Ok(copies.chain(old.iter().cloned()).collect())
    }
}

/// The name of a service without the values that a group gave its `args`.
fn plain(name: &str) -> &str {
    name.split(" (").next().unwrap_or(name)
}

/// What people call the service `name` and all that cannot live without it.
fn with_dependents<'a>(loaded: &'a Loaded, name: &'a str) -> BTreeSet<&'a str> {
    let named = |key: &'a str| plain(loaded.shown(key));
    let mut all = BTreeSet::from([named(name)]);
    loop {
        let needs = |key: &str| {
            let on = loaded.service(key).map_or(&[][..], |s| &s.depends_on);
            on.iter()
                .any(|on| all.contains(plain(loaded.shown(&on.value))))
        };
        let keys = loaded.project.resource.keys().map(String::as_str);
        let more: Vec<_> = keys.filter(|key| needs(key)).map(named).collect();
        let before = all.len();
        all.extend(more);
        if all.len() == before {
            return all;
        }
    }
}
