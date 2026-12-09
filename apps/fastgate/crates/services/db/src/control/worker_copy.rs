//! A worker may park one unprivileged copy from its control connection. An offline copy has
//! no client connections and uses only a parked slot.

use crate::lease::{By, Lease};
use crate::{lifecycle, runfile::RunFile, wire};
use fastgate_diag::{Diagnostic, codes::db as code};

pub(super) fn switch(
    run: &RunFile,
    pid: u32,
    name: &str,
    parked: bool,
) -> fastgate_diag::Result<()> {
    let _admitted = lifecycle::admitted(run)?;
    let _copy = lifecycle::copy_lock(run, name)?;
    let _width = lifecycle::case_width(run)?;
    let mut lease = Lease::read(&Lease::path(&run.cases_dir, name))?;
    if run.capacity.is_none()
        || lease.legacy_password.is_some()
        || lease.owner_pid != pid
        || lease.by != By::Handout
        || lease
            .case
            .as_ref()
            .is_some_and(|case| run.createdb_cases.contains(case))
    {
        return Err(wrong_peer());
    }
    let mut mgmt = run.management(lease.shard).map_err(failed)?;
    if !crate::records::has_registration(&mut mgmt, &run.run, &run.queue_run).map_err(failed)? {
        return Err(wrong_peer());
    }
    crate::access::change(run, &mut lease, &mut mgmt, parked, false)
}

pub(super) fn wrong_peer() -> Box<Diagnostic> {
    Diagnostic::error(
        &code::BAD_STATE,
        "the control connection cannot park or resume this copy",
    )
    .boxed()
}

fn failed(error: wire::PgError) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::BAD_STATE,
        format!("could not change a worker copy's admission: {error}"),
    )
    .boxed()
}
