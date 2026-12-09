use crate::config::common::{Setup, TARGET};

#[test]
fn path_independence_is_an_explicit_target_declaration() {
    let text = format!("{TARGET}path-independent = true\n");
    let loaded = Setup::new(&[("fastgate.toml", &text)], &[])
        .load(&[], &[])
        .expect("the target may declare path independence");
    assert!(loaded.target_path_independent("t"));
    assert!(!loaded.target_path_independent("unknown"));
    let rows = fastgate_workspace::config::show::effective(&loaded);
    let declaration = rows
        .iter()
        .find(|row| row.key == "target.t.path-independent")
        .expect("the loaded declaration is visible");
    assert_eq!(declaration.value, true);
    assert_eq!(declaration.source.to_string(), "fastgate.toml:4:20");
}

#[test]
fn declared_input_selection_does_not_imply_path_independence() {
    let text = format!("{TARGET}cache-inputs = 'declared'\n");
    let loaded = Setup::new(&[("fastgate.toml", &text)], &[])
        .load(&[], &[])
        .expect("the target may declare its inputs");
    assert!(!loaded.target_path_independent("t"));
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
    assert!(!loaded.target_path_independent("t"));
}
