//! What the runs of fastgate hold and use of the machine's cores.

use super::super::{Live, machine_charge};
use crate::model::{Machine, Registration};
use fastgate_base::widths::{Cores, Saw};

/// What the runs of fastgate hold of the machine's CPU, in threads. A child inside its live
/// parent's grant is part of that parent.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CpuShares {
    /// The widths they were granted.
    pub granted: f64,
    /// What their own counters measured over the window.
    pub measured: f64,
    /// The widths of those without a counter that had their threads for the whole window. The busy
    /// time that no counter explains is theirs first, up to this.
    pub unattributed: f64,
    /// What those that did not have their threads for the whole window may still come to use.
    pub starting: f64,
}

/// The CPU `leases` hold, measured over the last `window_ms`. The plan and the sampler both read
/// it, so what one charges to a run is never outside work to the other.
pub fn cpu_shares(leases: &[Live], window_ms: Option<u64>) -> CpuShares {
    shares_beside(leases, window_ms, None)
}

/// The same without the run `own`.
fn shares_beside(leases: &[Live], window_ms: Option<u64>, own: Option<&Registration>) -> CpuShares {
    let mut shares = CpuShares::default();
    for live in leases {
        let is_own = own.is_some_and(|own| live.lease.ticket.registration() == *own);
        if is_own || !machine_charge(&live.lease.ticket, leases) {
            continue;
        }
        let width = f64::from(live.common_threads());
        let used = match live.lease.ticket.overlap {
            Some((common, total)) if common < total => {
                // A slice counter spans the peer's entire set. The host
                // sample alone can say how much of it ran on our CPUs.
                if window_ms.is_some() {
                    shares.unattributed += width;
                }
                shares.granted += width;
                continue;
            }
            _ => live.cpu_threads.unwrap_or_default(),
        };
        shares.granted += width;
        shares.measured += used;
        if !super::covered(window_ms, live) {
            shares.starting += (width - used).max(0.0);
        } else if live.cpu_threads.is_none() {
            shares.unattributed += width;
        }
    }
    shares
}

/// What a plan on `machine` counts of its cores beside the run `own`, for the record of that run.
/// `leases` are the ones it plans with.
pub fn saw(machine: &Machine, leases: &[Live], own: Option<&Registration>) -> Saw {
    let window = machine.cpu_window_ms;
    let beside = shares_beside(leases, window, own);
    let measured = |cores: f64| window.map(|_| Cores::of(cores));
    let outside = outside_cores(machine, &cpu_shares(leases, window));
    Saw {
        granted: Cores::of(beside.granted),
        // What a run without a counter uses, nobody can tell from what other programs use.
        busy: measured(beside.measured).filter(|_| beside.unattributed == 0.0),
        starting: measured(beside.starting),
        others: measured(outside),
    }
}

/// The cores that programs outside fastgate keep busy beside the runs that have `shares`. Only what is
/// left after the runs without a counter may consume the reserve.
pub(super) fn outside_cores(machine: &Machine, shares: &CpuShares) -> f64 {
    (machine.busy_threads - shares.measured - shares.unattributed).max(0.0)
}
