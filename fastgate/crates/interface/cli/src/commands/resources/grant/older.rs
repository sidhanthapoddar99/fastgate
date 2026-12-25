//! A service without `request` stands where its own commands put it: at a port, a name or a folder
//! that all its versions have in common. So its older versions end before a new one starts, and those
//! with other `args` too, because nothing says that these choose the place.
use super::super::recovery;
use super::{Entry, Grant};
use fastgate_exec::process::capture::Session;
use fastgate_run::session::{ResourceFault, ResourceGrant};
use fastgate_workspace::config::Loaded;
use std::collections::BTreeSet;
use std::sync::Arc;

/// Ends the other versions of `name`, and of the services that need it. Says whether a run still
/// uses one, which then stays.
pub(super) fn end(
    grant: &Grant<'_>,
    name: &str,
    capture: &Arc<Session>,
    stopped: &dyn Fn() -> bool,
) -> Result<bool, ResourceFault> {
    let store = grant.lease()?.store();
    let root = grant.home.root().to_str().ok_or("unknown resource home")?;
    let found = Older::of(grant, name).find(root)?;
    let inside = (capture.clone(), grant.stop_check()?);
    recovery::end_versions(store, root, found, inside, stopped)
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
