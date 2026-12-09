//! Copies made outside any run's lease, which the live tests need on purpose: a stray copy for
//! collection to find, or a name that another database already holds. A run's own cases make
//! their copies through the lifecycle, which writes a lease before each create; both reach the
//! same create.

use crate::copy::{self, Copy, Created, DRAWS, Options, all_taken, drop_copy, plan};
use crate::timing::CopyTimings;
use crate::wire::{Conn, Target};

/// Make the planned copy `planned` of `template`, over the open management connection `mgmt`: the
/// database, its renamed schemas and its own role. `copy_target` gives the superuser's sign-in to a
/// database by name. A failure after the create drops what was made.
pub fn create(
    mgmt: &mut Conn,
    copy_target: &dyn Fn(&str) -> Target,
    template: &str,
    template_schemas: &[String],
    planned: &Copy,
) -> fastgate_diag::Result<Created> {
    let result = copy::create_with_options(
        mgmt,
        copy_target,
        template,
        template_schemas,
        planned,
        Options::default(),
        &mut CopyTimings::default(),
    );
    if result.is_err() {
        let _ = drop_copy(mgmt, planned);
    }
    result
}

/// Plan and create a copy for `run`, drawing a new plan when a name is taken. Nothing records it:
/// a run's cases go through the lifecycle, which writes a lease before each create.
pub fn make(
    mgmt: &mut Conn,
    copy_target: &dyn Fn(&str) -> Target,
    template: &str,
    run: &str,
    template_schemas: &[String],
) -> fastgate_diag::Result<Copy> {
    for _ in 0..DRAWS {
        let planned = plan(run, template_schemas.len())?;
        if create(mgmt, copy_target, template, template_schemas, &planned)? == Created::Made {
            return Ok(planned);
        }
    }
    Err(all_taken())
}
