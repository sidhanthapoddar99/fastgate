use super::*;

#[test]
fn a_reset_refuses_an_in_flight_pass() {
    use fast_gate_observe::{InputKind, ordinary::declared_input};

    let fixture = Fixture::new();
    let root = fixture.root.path();
    let key = fixture.selector("runner", "stable");
    let path = root.join("input");
    fs::write(&path, "unchanged").unwrap();
    let input = declared_input(root, path, InputKind::Content)
        .unwrap()
        .relative_to(root);
    let attempt = fixture.attempt();
    let finish_pass = || {
        fixture
            .results
            .remember(root, &attempt, &key, "in-flight", vec![input])
    };

    reenable(&fixture);

    assert!(finish_pass().is_err(), "a pre-reset pass was published");
    assert!(matches!(fixture.lookup(&key, 0), Lookup::Miss(_)));
}

#[test]
fn a_reset_refuses_an_in_flight_sample_disable() {
    let fixture = Fixture::new();
    let key = fixture.selector("runner", "stable");
    remember_fixture(&fixture, &key, "sampled");
    let attempt = fixture.attempt();
    let sampled =
        fixture
            .results
            .lookup_verified(fixture.root.path(), "t", &key, SampleRate(10_000), |_| true);
    assert!(matches!(sampled, Lookup::Sample(origin) if origin == "sampled"));
    let finish_sample = || fixture.results.disable(&attempt, "late sample disagreed");

    reenable(&fixture);

    assert!(
        !finish_sample().unwrap(),
        "a pre-reset sample disabled reuse"
    );
    assert!(matches!(fixture.lookup(&key, 0), Lookup::Miss(_)));
}
