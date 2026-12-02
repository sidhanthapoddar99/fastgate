//! A compiled pass can be reused only under the environment of the admitted job.

use super::{Driver, Hit, Pending, Proof};
use fast_gate_cache::ordinary::Lookup;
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
    if !matches!(record.proof, Proof::Compiled) {
        return None;
    }
    let root = &driver.work.loaded.root;
    let declared = record.declared.as_ref()?;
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
    // The job may have waited for admission. Check the declared inventory at the point of reuse.
    let current = match declared.finish(driver.work.loaded) {
        Ok(current) => current,
        Err(why) => {
            pending.note = Some(why);
            pending.record = None;
            return None;
        }
    };
    match record
        .results
        .lookup_declared(root, target, &record.selector, record.rate, &current)
    {
        Lookup::Hit(origin) => {
            let counts = record.results.pass_counts(&record.selector, &origin)?;
            Some(Hit {
                origin,
                counts,
                declared: true,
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
