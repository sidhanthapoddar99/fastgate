//! Match the exact admitted environment when the runner or a needed step depends on it.

use super::{Driver, Hit, Pending};
use fast_gate_cache::ordinary::{Attempt, Lookup};
use fast_gate_queue::jobs::lifecycle::AdmittedJob;

pub(super) fn resolve(
    pending: &mut Pending,
    driver: &Driver<'_, '_>,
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
        .filter(|(name, _)| name != fast_gate_queue::LEASE_ENV)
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
                origin,
                counts,
                declared: record.declared.is_some(),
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
        loaded: &fast_gate_config::Loaded,
        target: &str,
    ) -> Result<(Attempt, Lookup), String> {
        let attempt = self.results.begin(target).map_err(|why| why.0)?;
        let Some(declared) = &self.declared else {
            let lookup = self
                .results
                .lookup(&loaded.root, target, &self.selector, self.rate);
            return Ok((attempt, lookup));
        };
        // The job may have waited for admission. Check the inventory at the point of reuse.
        let current = declared.finish(loaded)?;
        let lookup =
            self.results
                .lookup_declared(&loaded.root, target, &self.selector, self.rate, &current);
        Ok((attempt, lookup))
    }
}
