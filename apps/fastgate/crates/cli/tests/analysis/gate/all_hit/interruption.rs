use super::{ALL, assert_all_hit, fixture, guard_off};
use fixture::{interrupt_validation, project, queue_sequence, warm};

#[test]
fn ctrl_c_on_a_positioned_native_pass_read_interrupts_the_gate() {
    if guard_off() {
        return;
    }
    let sample = project(false);
    assert_all_hit(&warm(&sample, ALL));
    let sequence = queue_sequence(&sample);

    // Filter by the fixture's native segments so changes in earlier startup reads cannot move
    // the injection. Trace only the supervisor so the signal cannot reach any other process.
    let (doc, trace) = interrupt_validation(&sample, ALL);
    assert!(
        trace.contains("pread64(") && trace.contains("SIGINT"),
        "{trace}"
    );
    assert_eq!(doc["exit_code"], 130, "{doc}");
    assert_eq!(doc["ok"], false, "{doc}");
    assert!(doc["lease"].is_null(), "{doc}");
    assert_eq!(queue_sequence(&sample), sequence);
    assert!(
        doc["diagnostics"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|note| note["cause"] == "the gate was interrupted"),
        "{doc}"
    );
}
