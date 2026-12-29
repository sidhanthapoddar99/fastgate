use super::{Command, WhyRan, run, unit};
use crate::recurring_misses;

fn changed(n: i64, input: &str) -> Command {
    let mut c = run(&n.to_string(), n);
    let mut why = WhyRan::new(WhyRan::CHANGED);
    why.changed.push(input.into());
    why.name = (input == "environment").then(|| "PATH".into());
    c.targets[0].why_ran = Some(why);
    c
}

#[test]
fn requires_the_same_sole_reason_in_measured_whole_passes() {
    for input in ["tools", "toolchain", "settings", "environment"] {
        let first = changed(1, input);
        let mut second = changed(2, input);
        assert!(recurring_misses(&[&first]).is_empty());
        let rows = recurring_misses(&[&first, &second]);
        assert_eq!(rows[0].misses, 2);
        assert_eq!(rows[0].check_ms, 160_000);
        assert_eq!(rows[0].first_name.is_some(), input == "environment");
        second.filter = Some("one".into());
        assert!(recurring_misses(&[&first, &second]).is_empty());
        second.filter = None;
        second.targets[0]
            .why_ran
            .as_mut()
            .unwrap()
            .changed
            .push("files".into());
        assert!(recurring_misses(&[&first, &second]).is_empty());
    }
}

#[test]
fn gate_units_have_their_own_time_and_reuse_is_excluded() {
    let mut runs = [changed(1, "toolchain"), changed(2, "toolchain")];
    for c in &mut runs {
        let mut lint = unit("api", Some(3), None);
        lint.why_ran = c.targets.remove(0).why_ran;
        c.units.push(lint);
    }
    assert_eq!(recurring_misses(&[&runs[0], &runs[1]])[0].check_ms, 6000);
    runs[1].units[0].reused = true;
    assert!(recurring_misses(&[&runs[0], &runs[1]]).is_empty());
}
