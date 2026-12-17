use crate::config::common::{LANE, Setup, TARGET};

#[test]
fn a_pass_serves_every_checkout_unless_the_target_says_otherwise() {
    let text = format!("{TARGET}path-independent = true\n");
    let loaded = Setup::new(&[("fastgate.toml", &text)], &[])
        .load(&[], &[])
        .expect("the target may declare path independence");
    assert!(!loaded.bound_to_checkout("t"));
    assert!(!loaded.bound_to_checkout("unknown"));
    let rows = fastgate_workspace::config::show::effective(&loaded);
    let declaration = rows
        .iter()
        .find(|row| row.key == "target.t.path-independent")
        .expect("the loaded declaration is visible");
    assert_eq!(declaration.value, true);
    assert_eq!(declaration.source.to_string(), format!("{LANE}:6:20"));
}

#[test]
fn declared_inputs_do_not_bind_a_pass_to_its_checkout() {
    let text = format!("{TARGET}cache-inputs = 'declared'\n");
    let loaded = Setup::new(&[("fastgate.toml", &text)], &[])
        .load(&[], &[])
        .expect("the target may declare its inputs");
    assert!(!loaded.bound_to_checkout("t"));
}

#[test]
fn a_checkout_can_withdraw_the_shared_declaration() {
    let text = format!("{TARGET}path-independent = true\n");
    let local = "[target.t]\npath-independent = false\n";
    let loaded = Setup::new(
        &[("fastgate.toml", &text), ("fastgate.local.toml", local)],
        &[],
    )
    .load(&[], &[])
    .expect("the checkout may withdraw the declaration");
    assert!(loaded.bound_to_checkout("t"));
}
