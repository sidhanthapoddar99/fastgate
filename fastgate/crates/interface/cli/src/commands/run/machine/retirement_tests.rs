//! Which code a launcher's retirement is reported under.

use super::*;

/// A kill at the memory budget gets its own code, apart from the write cap and the memory floor.
#[test]
fn a_budget_kill_is_reported_under_its_own_code() {
    use fastgate_queue::launch::{MEMORY_BUDGET_KILLED, WRITE_CAP_EXCEEDED};
    let budget = format!("{MEMORY_BUDGET_KILLED}: fastgate sampled a footprint of 1.0 GiB");
    assert_eq!(retirement_code(&budget).id, code::MEMORY_BUDGET_KILLED.id);
    let cap = format!("{WRITE_CAP_EXCEEDED}: observed 9 bytes, limit 1");
    assert_eq!(retirement_code(&cap).id, code::COMMAND_NOT_RUN.id);
    assert_eq!(
        retirement_code("the floor stopped holding").id,
        code::FLOOR_BROKEN.id
    );
}
