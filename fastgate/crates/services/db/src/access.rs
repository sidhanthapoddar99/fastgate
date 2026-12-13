//! Restartable connection fencing for a leased worker copy.

use crate::copy;
use crate::lease::{Lease, Transition};
use crate::lifecycle;
use crate::runfile::RunFile;
use crate::wire::{Conn, PgError, ident, literal};
use fastgate_diag::{Diagnostic, codes::db as code};
use std::path::Path;

/// The caller holds case width. A retry drives the stored transition to the same server state.
pub(crate) fn change(
    run: &RunFile,
    lease: &mut Lease,
    mgmt: &mut Conn,
    parked: bool,
    retiring: bool,
) -> fastgate_diag::Result<()> {
    if !copy::published(mgmt, &lease.copy(run))? {
        return Err(failed("the worker copy has no database ownership proof"));
    }
    if !retiring && !lease.charges(parked) {
        lifecycle::check_width(run, parked)?;
    }
    let name = lease.name.clone();
    advance(&run.cases_dir, lease, parked, || {
        mgmt.execute(&format!(
            "ALTER DATABASE {} ALLOW_CONNECTIONS {}",
            ident(&name),
            !parked
        ))
        .map_err(sql)?;
        if parked {
            drain(mgmt, &name)?;
        }
        Ok(())
    })
}

fn advance(
    directory: &Path,
    lease: &mut Lease,
    parked: bool,
    apply: impl FnOnce() -> fastgate_diag::Result<()>,
) -> fastgate_diag::Result<()> {
    let wanted = if parked {
        Transition::Parking
    } else {
        Transition::Resuming
    };
    match lease.transition {
        Some(pending) if pending != wanted => {
            return Err(failed("finish the pending worker transition first"));
        }
        None if lease.parked != parked => {
            lease.transition = Some(wanted);
            lease.write(directory)?;
        }
        _ => {}
    }
    apply()?;
    if lease.transition.take().is_some() {
        lease.parked = parked;
        lease.write(directory)?;
    }
    Ok(())
}

fn drain(mgmt: &mut Conn, name: &str) -> fastgate_diag::Result<()> {
    let rows = mgmt
        .query(&format!(
            "SELECT pg_terminate_backend(pid, 5000) FROM pg_stat_activity WHERE datname = {}",
            literal(name),
        ))
        .map_err(sql)?;
    if rows.iter().all(|row| row[0].as_deref() == Some("t")) {
        Ok(())
    } else {
        Err(failed("a parked copy still has a live database connection"))
    }
}

pub(crate) fn sql(error: PgError) -> Box<Diagnostic> {
    failed(format!(
        "could not change a worker copy's admission: {error}"
    ))
}

fn failed(cause: impl Into<String>) -> Box<Diagnostic> {
    Diagnostic::error(&code::BAD_STATE, cause).boxed()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lease::By;

    #[test]
    fn retry_after_failed_resume_keeps_both_capacity_charges() {
        let dir = tempfile::tempdir().unwrap();
        let copy = copy::plan("0123456789abcdef", 1).unwrap();
        let mut lease = Lease::new(&copy, 0, None, By::Handout, 1);
        lease.parked = true;
        lease.write(dir.path()).unwrap();
        assert!(
            advance(dir.path(), &mut lease, false, || Err(failed(
                "simulated SQL error"
            )))
            .is_err()
        );
        let mut lease = Lease::read(&Lease::path(dir.path(), &copy.name)).unwrap();
        assert_eq!(lease.transition, Some(Transition::Resuming));
        assert!(lease.charges(true) && lease.charges(false));
        advance(dir.path(), &mut lease, false, || Ok(())).unwrap();
        let lease = Lease::read(&Lease::path(dir.path(), &copy.name)).unwrap();
        assert!(lease.online());
        assert!(lease.charges(false));
    }
}
