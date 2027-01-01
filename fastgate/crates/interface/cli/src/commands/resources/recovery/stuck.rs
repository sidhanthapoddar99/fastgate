//! Copies whose own cleanup failed, such as on a server that is full. They do not keep their
//! service: its cleanup takes them along. Only what is left after that is told and stays charged.
use super::{Entry, Registration, Report, Retired, Store, fault};
use fastgate_diag::Diagnostic;

pub(super) struct Stuck {
    pub(super) owner: Registration,
    pub(super) entry: Entry,
    /// Its place in the report, when that has one for it.
    pub(super) row: Option<usize>,
    pub(super) error: Diagnostic,
}

impl Stuck {
    /// Whether `key`, which `who` holds, is this copy.
    fn is(&self, root: &str, who: &Registration, key: &str) -> bool {
        let entry = || Entry::decode(key, root, who.run.as_str(), who.seq).ok()?;
        *who == self.owner && entry().is_some_and(|entry| entry.token == self.entry.token)
    }

    /// Whether it is a copy of `service`.
    fn of(&self, service: &Entry) -> bool {
        let pin = self.entry.pin.as_ref();
        pin.is_some_and(|pin| pin.generation == service.token)
    }

    fn forget(&self, root: &str, store: &Store) -> Result<(), String> {
        let claimed = store
            .claim_service_recovery(&self.owner)
            .map_err(|why| why.cause)?;
        let Some((_lease, keys)) = claimed else {
            return Ok(());
        };
        let Some(key) = keys.iter().find(|key| self.is(root, &self.owner, key)) else {
            return Ok(());
        };
        let owner = &self.owner;
        let entry = Entry::decode(key, root, owner.run.as_str(), owner.seq)?;
        let entry = entry.ok_or("a copy of an ended service changed")?;
        let journal = Retired {
            store,
            registration: owner,
        };
        fastgate_run::session::forget_copy(root.as_ref(), &entry, &journal)
    }
}

impl Report {
    pub(super) fn is_stuck(&self, root: &str, who: &Registration, key: &str) -> bool {
        self.stuck.iter().any(|copy| copy.is(root, who, key))
    }

    /// `service` has ended, and its stuck copies with it.
    pub(super) fn ended(&mut self, root: &str, store: &Store, service: &Entry) {
        let (gone, stuck) = std::mem::take(&mut self.stuck)
            .into_iter()
            .partition::<Vec<_>, _>(|copy| copy.of(service));
        self.stuck = stuck;
        for copy in gone {
            match copy.forget(root, store) {
                Ok(()) => {
                    self.not_ended.remove(copy.entry.token.as_str());
                    if let Some(row) = copy.row {
                        self.rows[row].state = "retired";
                    }
                }
                Err(why) => self.errors.extend([copy.error, fault(why)]),
            }
        }
    }
}
