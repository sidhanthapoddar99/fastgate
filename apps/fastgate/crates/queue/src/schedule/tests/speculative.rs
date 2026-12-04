use super::*;

fn speculative(run: &str) -> Ticket {
    ticket(
        run,
        "p",
        Class::from("speculative".to_owned()),
        (1, 2),
        1,
        0,
    )
}

#[test]
fn only_one_speculative_run_fits_an_idle_machine() {
    let p = run(
        &machine(),
        &[],
        vec![speculative("first"), speculative("second")],
    );

    assert_eq!(granted(&p), vec![("first".to_owned(), 2)]);
}

#[test]
fn an_idle_run_waits_even_if_the_foreground_waiter_cannot_fit() {
    let m = machine();
    let mut foreground = suite("foreground", "q", 1);
    foreground.ask.threads_min = 32;
    foreground.ask.threads_max = 32;
    let p = run(&m, &[], vec![speculative("background"), foreground]);

    assert!(granted(&p).is_empty());
    assert_eq!(names(&p), ["foreground", "background"]);
}

#[test]
fn a_speculative_run_waits_when_a_foreground_lease_holds_spare_machine_room() {
    let active = live(edit("foreground", "q", 0), 1);
    let p = run(&machine(), &[active], vec![speculative("background")]);

    assert!(granted(&p).is_empty());
}

#[test]
fn foreground_waits_for_a_live_speculative_scope_to_retire() {
    let active = live(speculative("background"), 1);
    let p = run(&machine(), &[active], vec![edit("foreground", "q", 1)]);

    assert!(granted(&p).is_empty());
}

#[test]
fn below_the_machine_floor_speculative_work_does_not_start() {
    for m in [
        Machine::fixed(7, 32 * GIB, 32 * GIB),
        Machine::fixed(16, 15 * GIB, 15 * GIB),
    ] {
        let p = run(&m, &[], vec![speculative("background")]);
        assert!(granted(&p).is_empty());
    }
}
