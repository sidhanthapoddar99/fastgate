//! Match the exact admitted environment when the runner or a needed step depends on it.

use super::{Driver, Hit, Pending};
use fastgate_cache::ordinary::{Attempt, Lookup};
use fastgate_queue::jobs::lifecycle::AdmittedJob;

pub(super) fn resolve(
    pending: &mut Pending,
    driver: &Driver<'_, '_, '_>,
    target: &str,
    job: &AdmittedJob,
) -> Option<Hit> {
    if driver.interrupt.requested() {
        return None;
    }
    let record = pending.record.as_mut()?;
    if !record.needs_grant {
        return None;
    }
    let root = &driver.work.loaded.root;
    let environment = job
        .environment()
        .into_iter()
        .filter(|(name, _)| name != fastgate_queue::LEASE_ENV)
        .map(|(name, value)| (name.into(), value.into()));
    record.selector = record.results.selector(
        root,
        "",
        target,
        ["admission", &record.selector],
        environment,
    );
    let (attempt, lookup) = match record.lookup_after_admission(driver.work.loaded, target) {
        Ok(bound) => bound,
        Err(why) => {
            pending.note = Some(why);
            pending.record = None;
            return None;
        }
    };
    record.attempt = attempt;
    match lookup {
        Lookup::Hit(origin) => {
            let counts = record.results.pass_counts(&record.selector, &origin)?;
            Some(Hit {
                credit: super::lookup::Credit {
                    target: target.into(),
                    origin,
                    declared: record.declared.is_some(),
                    counts,
                    tree: None,
                },
                fallthrough: Pending::default(),
            })
        }
        Lookup::Sample(origin) => {
            record.sampled = Some(origin);
            None
        }
        Lookup::Miss(why) => {
            record.miss = Some(why);
            None
        }
        Lookup::Disabled => {
            pending.note =
                Some("a sampled verdict disagreed, so the target's cache is disabled".into());
            pending.record = None;
            None
        }
    }
}

impl super::Recording {
    fn lookup_after_admission(
        &self,
        loaded: &fastgate_config::Loaded,
        target: &str,
    ) -> Result<(Attempt, Lookup), String> {
        let lookup = if let Some(declared) = &self.declared {
            // The job may have waited. Check the inventory at the point of reuse.
            let current = declared.finish(loaded)?;
            self.results
                .lookup_declared(&loaded.root, target, &self.selector, self.rate, &current)
        } else {
            self.results
                .lookup(&loaded.root, target, &self.selector, self.rate)
        };
        lookup.into_attempt()
    }
}
