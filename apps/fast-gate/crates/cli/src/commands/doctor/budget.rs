use clap::ArgMatches;
use fast_gate_config::global::Builds;
use fast_gate_home::Area;
use fast_gate_queue::builds::{self, Inventory};
use fast_gate_queue::{Limits, Store, machine};
use serde::Serialize;

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;
const FIRST_GRANT: u64 = 4 * GIB;

#[derive(Debug, Serialize)]
pub(super) struct Report {
    pub mode: &'static str,
    pub configured_bytes: Option<u64>,
    pub occupied_bytes: Option<u64>,
    pub retained_per_checkout_bytes: Option<u64>,
    pub active_grant_bytes: Option<u64>,
    pub requested_checkouts: u32,
    pub proposed_checkouts: u32,
    pub proposed_bytes: Option<u64>,
    pub config: Option<String>,
    pub source: Option<&'static str>,
    pub note: Option<String>,
}

impl Report {
    fn empty(config: &Builds, checkouts: u32) -> Self {
        Self {
            mode: if config.ram_budget.is_some() {
                "configured"
            } else {
                "disk"
            },
            configured_bytes: None,
            occupied_bytes: None,
            retained_per_checkout_bytes: None,
            active_grant_bytes: None,
            requested_checkouts: checkouts,
            proposed_checkouts: 0,
            proposed_bytes: None,
            config: None,
            source: None,
            note: None,
        }
    }

    pub(super) fn observe(args: &ArgMatches) -> Result<Self, crate::frame::spec::Failure> {
        let home = fast_gate_home::locate()?;
        let global =
            fast_gate_config::load_global(&home.path).map_err(crate::frame::spec::Failure)?;
        let builds = &global.global.builds;
        let checkouts = args.get_one::<u32>("ram-checkouts").copied().unwrap_or(1);
        let mut result = Self::empty(builds, checkouts);
        if let Err(why) = result.fill(args, &home.path, &global.global) {
            result.note = Some(why);
        }
        Ok(result)
    }

    fn fill(
        &mut self,
        args: &ArgMatches,
        home: &std::path::Path,
        global: &fast_gate_config::global::GlobalFile,
    ) -> Result<(), String> {
        let seen = machine::probe().map_err(|d| d.cause)?;
        let limits = Limits::from_config(&global.reserve).map_err(|d| d.cause)?;
        self.configured_bytes = global.builds.budget_bytes(seen.memory_total);
        self.mode = if self.configured_bytes.is_some() {
            "configured"
        } else {
            "disk"
        };
        let store = Store::existing(&Area::Queue.path(home)).map_err(|d| d.cause)?;
        let inventory = builds::inventory(store.as_ref()).map_err(|e| e.to_string())?;
        self.occupied_bytes = Some(inventory.occupied_bytes);
        let (retained, grant, source) = measurements(args, &inventory)
            .ok_or("provide a measured full-run kernel memory peak and retained target size, or use a recent verified cache observation")?;
        self.retained_per_checkout_bytes = Some(retained);
        self.active_grant_bytes = Some(grant);
        self.source = Some(source);
        let ancestor_room = machine::cgroup::own()
            .map_err(|d| d.cause)?
            .ancestors()
            .try_fold(u64::MAX, |room, path| {
                machine::cgroup::memory(path)
                    .map(|cap| cap.map_or(room, |limit| room.min(limit.room())))
                    .map_err(|d| d.cause)
            })?;
        let room = builds::memory_room(store.as_ref(), limits, &seen).map_err(|d| d.cause)?;
        let room = room.min(ancestor_room);
        let reused = if source == "recent guarded runs" {
            inventory.occupied_bytes
        } else {
            0
        };
        let (count, bytes) = propose(
            self.requested_checkouts,
            retained,
            grant,
            reused,
            &inventory,
            room,
        )
        .ok_or(
            "the measured cache and one active build do not fit the current tmpfs and memory room",
        )?;
        self.proposed_checkouts = count;
        self.proposed_bytes = Some(bytes);
        self.config = Some(format!("[builds]\nram-budget = \"{}GiB\"", bytes / GIB));
        if count < self.requested_checkouts {
            self.note = Some("the proposal covers fewer checkouts than requested".into());
        }
        Ok(())
    }

    pub(super) fn text(&self) -> String {
        let mut text = format!("RAM build cache: {}\n", self.mode);
        if let Some(config) = &self.config {
            text.push_str(&format!(
                "Proposed for {} checkout(s), allowing one active build:\n{config}\n",
                self.proposed_checkouts
            ));
        }
        if let Some(why) = &self.note {
            text.push_str(why);
            text.push('\n');
        }
        text
    }
}

fn measurements(args: &ArgMatches, inventory: &Inventory) -> Option<(u64, u64, &'static str)> {
    if let (Some(retained), Some(peak)) = (
        args.get_one::<u64>("ram-retained-mib"),
        args.get_one::<u64>("ram-peak-mib"),
    ) {
        let retained = retained.checked_mul(MIB)?;
        let peak = peak.checked_mul(MIB)?;
        // Round up with the queue's usual headroom and keep the minimum grant available.
        return Some((retained, growth(peak)?, "supplied full-run measurement"));
    }
    Some((
        inventory.recent_retained_bytes?,
        growth(inventory.recent_peak_bytes?)?,
        "recent guarded runs",
    ))
}

fn growth(peak: u64) -> Option<u64> {
    Some(peak.checked_add(peak.div_ceil(4))?.max(FIRST_GRANT))
}

fn propose(
    requested: u32,
    retained: u64,
    grant: u64,
    reused: u64,
    inventory: &Inventory,
    room: u64,
) -> Option<(u32, u64)> {
    let fits = |count| {
        let held = retained.checked_mul(u64::from(count))?;
        let desired = held.checked_add(grant)?;
        // Current resident tmpfs pages already reduced MemAvailable. Only new bytes need room.
        let new = held.saturating_sub(reused).checked_add(grant)?;
        let bytes = desired.div_ceil(GIB).checked_mul(GIB)?;
        (new <= inventory.tmpfs_free_bytes.min(room)).then_some((count, bytes))
    };
    (1..=requested).rev().find_map(fits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_room_and_measured_retention_limit_the_proposed_checkout_count() {
        let mut view = Inventory {
            occupied_bytes: GIB,
            tmpfs_free_bytes: 10 * GIB,
            recent_retained_bytes: None,
            recent_peak_bytes: None,
        };
        assert_eq!(
            propose(3, 2 * GIB, 4 * GIB, GIB, &view, 7 * GIB),
            Some((2, 8 * GIB))
        );
        view.tmpfs_free_bytes = 4 * GIB;
        assert_eq!(propose(2, 2 * GIB, 4 * GIB, GIB, &view, 16 * GIB), None);
    }
}
