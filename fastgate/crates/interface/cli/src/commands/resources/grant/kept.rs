//! Only the generation lock holder may prepare or release a service.
//! A copy on any registration, even a dead one in recovery, pins it.
use super::*;

struct Held<'a> {
    charge: fastgate_queue::store::KeptService<'a>,
    store: &'a fastgate_queue::Store,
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
        store: lease.store(),
        owner,
        initial,
    })))
}

pub(in crate::commands::resources) fn pinned(
    store: &fastgate_queue::Store,
    owner: &Owner,
) -> Result<bool, String> {
    let prefix = Entry::pin_prefix(&owner.home, &owner.run);
    Ok(store
        .registered_services()
        .map_err(|d| d.cause)?
        .iter()
        .any(|(_, keys)| keys.iter().any(|key| key.starts_with(&prefix))))
}

impl GenerationGuard for Held<'_> {
    fn owner(&self) -> &Owner {
        &self.owner
    }
    fn initial(&self) -> Option<&Entry> {
        self.initial.as_ref()
    }
    fn pinned(&self) -> Result<bool, String> {
        pinned(self.store, &self.owner)
    }
}

impl Journal for Held<'_> {
    fn change(&self, old: Option<&str>, new: Option<&str>) -> Result<(), String> {
        self.charge.change(old, new).map_err(|d| d.cause)
    }
}
