//! Only the generation lock holder may prepare or release a service.
//! A copy on any registration, even a dead one in recovery, pins it.
use super::*;
use fastgate_queue::store::Circles;

struct Held<'a> {
    charge: fastgate_queue::store::KeptService<'a>,
    grant: &'a Grant<'a>,
    name: String,
    cost: u64,
    owner: Owner,
    initial: Option<Entry>,
}

pub(super) fn claim<'a>(
    grant: &'a Grant<'_>,
    name: &str,
    cost: u64,
) -> Result<Option<Box<dyn GenerationGuard + 'a>>, String> {
    let lease = grant.lease()?;
    let id = grant.service_id(name, cost)?;
    let Some(charge) = lease.claim_kept_service(&id).map_err(|d| d.cause)? else {
        return Ok(None);
    };
    let root = grant.home.root().to_str().ok_or("unknown resource home")?;
    let registration = charge.registration();
    let owner = Owner::new(root, "generation/1", &id, registration.seq);
    let name = grant.loaded.shown(name);
    let initial = charge
        .initial()
        .map(|key| {
            Entry::decode(key, root, &id, registration.seq)?
                .filter(|entry| {
                    entry.owner == owner
                        && entry.memory == cost
                        && entry.name == name
                        && entry.pin.is_none()
                })
                .ok_or_else(|| "prepared service owner changed".to_owned())
        })
        .transpose()?;
    Ok(Some(Box::new(Held {
        charge,
        grant,
        name: name.into(),
        cost,
        owner,
        initial,
    })))
}

/// Whether a copy still uses the service `owner`, other than those that `given_up` names.
pub(in crate::commands::resources) fn pinned(
    store: &fastgate_queue::Store,
    owner: &Owner,
    given_up: impl Fn(&fastgate_schedule::model::Registration, &str) -> bool,
) -> Result<bool, String> {
    let prefix = Entry::pin_prefix(&owner.home, &owner.run);
    Ok(store
        .registered_services()
        .map_err(|d| d.cause)?
        .iter()
        .any(|(who, keys)| {
            keys.iter()
                .any(|key| key.starts_with(&prefix) && !given_up(who, key))
        }))
}

impl GenerationGuard for Held<'_> {
    fn owner(&self) -> &Owner {
        &self.owner
    }
    fn initial(&self) -> Option<&Entry> {
        self.initial.as_ref()
    }
    fn pinned(&self) -> Result<bool, String> {
        pinned(self.grant.lease()?.store(), &self.owner, |_, _| false)
    }

    // While copies are live the only permitted transition is to
    // withdraw the original proof, without changing any ownership.
    fn drain(&self, scope: Option<String>) -> Result<Entry, String> {
        let initial = self.initial().ok_or("no prepared service")?;
        let mut closed = initial.clone();
        let service = closed.kept.as_mut().ok_or("missing generation state")?;
        if service.proof.take().is_some() {
            if let Some(record) = scope {
                closed
                    .stop
                    .as_mut()
                    .ok_or("missing release plan")?
                    .cleanup_scope = Some(record);
            }
            self.charge
                .change(Some(&initial.encode()?), Some(&closed.encode()?))
                .map_err(|d| d.cause)?;
        }
        Ok(closed)
    }

    fn checked(&self, scope: &str) -> Result<(), String> {
        let initial = self.initial().ok_or("no prepared service")?;
        let mut probing = initial.clone();
        probing
            .kept
            .as_mut()
            .ok_or("missing generation state")?
            .proof = None;
        probing
            .stop
            .as_mut()
            .ok_or("missing release plan")?
            .cleanup_scope = Some(scope.to_owned());
        self.charge
            .change(Some(&probing.encode()?), Some(&initial.encode()?))
            .map_err(|d| d.cause)
    }

    fn wait_for_pins(
        self: Box<Self>,
        until: std::time::Instant,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<(), fastgate_run::session::ResourceFault> {
        let prefix = self
            .initial()
            .ok_or("generation unavailable")?
            .copy_prefix();
        let lease = self.grant.lease()?;
        let all = Entry::pin_prefix(&self.owner.home, "");
        let root = self
            .grant
            .home
            .root()
            .to_str()
            .ok_or("unknown resource home")?;
        drop(self);
        lease.store().wait_for_service_return(
            &lease.registration(),
            (&all, &prefix),
            until,
            &|owner| {
                super::super::recovery::return_copies(lease.store(), root, &prefix, owner, || {
                    cancelled() || std::time::Instant::now() >= until
                })
            },
            (cancelled, Circles::Refused),
        )
    }

    fn prepared(&self, old: &str, new: &str, names: &[&str]) -> Result<(), String> {
        self.verify(Some(old), Some(new))?;
        if self.pinned()? {
            return Err("prepared service still has borrowers".into());
        }
        let ids = fastgate_queue::machine::service_containers(names);
        self.charge
            .change_with_containers(Some(old), Some(new), Some(&ids))
            .map_err(|d| d.cause)
    }

    fn pin(&self, receipt: &str) -> Result<(), String> {
        let store = self.grant.lease()?.store();
        let handles = store
            .recovering_services(self.charge.registration())
            .map_err(|d| d.cause)?;
        let key = handles
            .first()
            .filter(|_| handles.len() == 1)
            .ok_or("missing prepared service receipt")?;
        let current = self.verify(Some(key), None)?;
        if current
            .kept
            .as_ref()
            .and_then(|s| s.proof.as_ref())
            .is_none()
        {
            return Err("prepared service is not ready".into());
        }
        self.grant.change_copy(None, Some(receipt), Some(&current))
    }
}

impl Held<'_> {
    fn verify(&self, old: Option<&str>, new: Option<&str>) -> Result<Entry, String> {
        let home = self
            .grant
            .home
            .root()
            .to_str()
            .ok_or("unknown resource home")?;
        let entry = Entry::change_receipt(old, new, home, &self.owner)?;
        if entry.name != self.name || entry.memory != self.cost || entry.pin.is_some() {
            return Err("prepared service owner changed".into());
        }
        Ok(entry)
    }
}

impl Journal for Held<'_> {
    fn change(&self, old: Option<&str>, new: Option<&str>) -> Result<(), String> {
        self.verify(old, new)?;
        if self.pinned()? {
            return Err("prepared service still has borrowers".into());
        }
        self.charge.change(old, new).map_err(|d| d.cause)
    }
}
