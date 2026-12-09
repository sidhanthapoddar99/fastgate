use clap::ArgMatches;
#[cfg(target_os = "linux")]
use fastgate_queue::builds::{self, Budget, Holding, Inventory};
use fastgate_queue::bytes;
#[cfg(target_os = "linux")]
use fastgate_queue::{Store, machine};
#[cfg(target_os = "linux")]
use fastgate_store::Area;
use fastgate_workspace::config::global::Builds;
use serde::Serialize;
use std::fmt::Write;

#[cfg(target_os = "linux")]
const MIB: u64 = 1 << 20;
#[cfg(target_os = "linux")]
const GIB: u64 = 1 << 30;
#[cfg(target_os = "linux")]
const FIRST_GRANT: u64 = 4 * GIB;

#[derive(Debug, Serialize)]
pub(super) struct Report {
    pub mode: &'static str,
    pub configured_bytes: Option<u64>,
    pub effective_bytes: Option<u64>,
    pub budget_source: Option<&'static str>,
    pub occupied_bytes: Option<u64>,
    #[cfg(target_os = "linux")]
    pub checkouts: Vec<Holding>,
    #[cfg(not(target_os = "linux"))]
    pub checkouts: [(); 0],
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
            effective_bytes: None,
            budget_source: None,
            occupied_bytes: None,
            #[cfg(target_os = "linux")]
            checkouts: Vec::new(),
            #[cfg(not(target_os = "linux"))]
            checkouts: [],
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
        let home = fastgate_store::locate()?;
        let global = fastgate_workspace::config::load_global(&home.path)
            .map_err(crate::frame::spec::Failure)?;
        let builds = &global.global.builds;
        let checkouts = args.get_one::<u32>("ram-checkouts").copied().unwrap_or(1);
        let mut result = Self::empty(builds, checkouts);
        #[cfg(target_os = "linux")]
        if let Err(why) = result.fill(args, &home.path, &global.global) {
            result.note = Some(why);
        }
        #[cfg(not(target_os = "linux"))]
        {
            result.mode = "disk";
            result.note = Some("RAM build placement is unavailable on this platform".into());
        }
        Ok(result)
    }

    #[cfg(target_os = "linux")]
    fn fill(
        &mut self,
        args: &ArgMatches,
        home: &std::path::Path,
        global: &fastgate_workspace::config::global::GlobalFile,
    ) -> Result<(), String> {
        let seen = machine::probe().map_err(|d| d.cause)?;
        let limits = crate::commands::queue::limits(&global.reserve).map_err(|d| d.cause)?;
        let bytes = global.builds.budget_bytes(seen.memory_total);
        let budget = Budget::from_bytes(bytes.map_err(|d| d.cause)?);
        self.record_budget(budget);
        let store = Store::existing(&Area::Queue.path(home)).map_err(|d| d.cause)?;
        let mut inventory = builds::inventory(store.as_ref()).map_err(|e| e.to_string())?;
        self.occupied_bytes = Some(inventory.occupied_bytes);
        self.checkouts = std::mem::take(&mut inventory.checkouts);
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

    #[cfg(target_os = "linux")]
    fn record_budget(&mut self, budget: Budget) {
        if let Budget::Configured(value) = budget {
            self.configured_bytes = Some(value);
            self.budget_source = Some("fastgate.toml");
        }
        self.effective_bytes = Some(budget.bytes());
        self.mode = if budget.bytes() == 0 {
            "disk"
        } else {
            "configured"
        };
    }

    pub(super) fn text(&self) -> String {
        let mut text = format!("RAM build cache: {}\n", self.mode);
        if let Some((amount, source)) = self.effective_bytes.zip(self.budget_source) {
            let _ = writeln!(
                text,
                "  {} machine-wide budget from {source}",
                bytes(amount)
            );
        }
        if let Some(used) = self.occupied_bytes {
            let _ = writeln!(text, "  {} occupied", bytes(used));
        }
        #[cfg(target_os = "linux")]
        for holder in &self.checkouts {
            let _ = writeln!(
                text,
                "  {} retained · {} growth reserved · {}",
                bytes(holder.retained_bytes),
                bytes(holder.reserved_growth_bytes),
                holder.checkout.display()
            );
        }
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

#[cfg(target_os = "linux")]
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

#[cfg(target_os = "linux")]
fn growth(peak: u64) -> Option<u64> {
    Some(peak.checked_add(peak.div_ceil(4))?.max(FIRST_GRANT))
}

#[cfg(target_os = "linux")]
fn propose(
    requested: u32,
    retained: u64,
    grant: u64,
    reused: u64,
    inventory: &Inventory,
    room: u64,
) -> Option<(u32, u64)> {
    // Current resident tmpfs pages already reduced MemAvailable. Only new bytes need room.
    let new_room = inventory.tmpfs_free_bytes.min(room).checked_sub(grant)?;
    let max_rounded = u64::MAX - u64::MAX % GIB;
    let held_room = new_room
        .saturating_add(reused)
        .min(max_rounded.checked_sub(grant)?);
    let limit = held_room.checked_div(retained).unwrap_or(u64::MAX);
    let count = u32::try_from(u64::from(requested).min(limit)).ok()?;
    let desired = retained * u64::from(count) + grant;
    (count > 0).then_some((count, desired.div_ceil(GIB) * GIB))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn live_room_and_measured_retention_limit_the_proposed_checkout_count() {
        let mut view = Inventory {
            occupied_bytes: GIB,
            tmpfs_free_bytes: 10 * GIB,
            ..Inventory::default()
        };
        assert_eq!(
            propose(3, 2 * GIB, 4 * GIB, GIB, &view, 7 * GIB),
            Some((2, 8 * GIB))
        );
        view.tmpfs_free_bytes = 4 * GIB;
        assert_eq!(propose(2, 2 * GIB, 4 * GIB, GIB, &view, 16 * GIB), None);
        view.tmpfs_free_bytes = 100 * GIB;
        assert_eq!(
            propose(u32::MAX, GIB, GIB, 0, &view, 101 * GIB),
            Some((99, 100 * GIB))
        );
    }
}
