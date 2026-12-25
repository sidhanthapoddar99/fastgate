//! A previous runner could publish a passing receipt for image B using results from A.

use super::*;
use std::os::unix::fs::PermissionsExt;

#[test]
fn image_receipts_require_fresh_runner_results_after_upgrade() {
    // Tests upgrading legacy old-pass VerdictKey receipts that predate the run graph.
    let checkout = with_image();
    fs::write(
        checkout.home.root().join(fastgate_base::config_files::MAIN),
        "run-graph: \"beside\"\n",
    )
    .unwrap();
    let lang = StubRust::default();
    let languages = Languages::new().with(&lang);
    let dir = checkout.claim("legacy");
    let mut run = checkout.run(&checkout.home, &dir, &languages);
    let asked = checkout.asked(&checkout.names);
    run.decide_all(&asked);
    for name in &checkout.names {
        let old = previous_key(&run, name);
        run.pending.get_mut(name).unwrap().choice.key = old;
    }
    let finished = run.finish(&passing_report(&checkout.names), Ok(()));
    for note in finished.notes.values() {
        assert!(
            note.why.contains("a verified pass was stored"),
            "{}",
            note.why
        );
    }

    let dir = checkout.claim("upgrade");
    let mut run = checkout.run(&checkout.home, &dir, &languages);
    let decision = run.decide_all(&asked);
    assert!(decision.reused.contains_key("ordinary.unit"));
    assert!(!decision.reused.contains_key("service.unit"));
}

pub(super) fn with_image() -> Checkout {
    let mut checkout = Checkout::new(vec!["service".into(), "ordinary".into()], |_| "note");
    let path = checkout
        .loaded
        .root
        .join(".fastgate/boundaries/service.yaml");
    let source = fs::read_to_string(&path).unwrap();
    let text = source.replace("unit: {", "unit: { container-images: ['db:1'],");
    assert_ne!(text, source);
    fs::write(path, text).unwrap();
    super::super::tests::committed_checkout(&checkout.loaded.root);
    checkout.loaded = load(&checkout.loaded.options).unwrap();
    let client = checkout.dir.path().join("bin/docker");
    fs::write(&client, "#!/bin/sh\necho sha256:B\n").unwrap();
    fs::set_permissions(client, fs::Permissions::from_mode(0o700)).unwrap();
    checkout
}

fn previous_key(run: &Run<'_>, name: &str) -> VerdictKey {
    let pending = &run.pending[name];
    let before = &pending.before;
    let facts: Vec<_> = before
        .facts()
        .iter()
        .filter(|(key, _)| key != "fresh runner results")
        .cloned()
        .collect();
    assert_eq!(
        facts.iter().any(|(_, value)| value == "sha256:B"),
        name == "service.unit"
    );
    let config = &run.loaded.config.runs[name];
    let keyed = KeyedRun {
        action: &action(run.loaded, (name, config), Built::Alone).unwrap(),
        settings: &settings(run.loaded, name, config),
        environment: &written_environment(run.loaded, name, &pending.environment),
        configs: &[],
        inputs: before.inputs().stamps(),
        whole: Some(before.inputs().whole()),
        facts: &facts,
    };
    let scope = VerdictScope {
        root: &run.loaded.root,
        common_git_dir: &run.common_git_dir,
        project_prefix: &run.place.repo.prefix,
    };
    run.store.verdict_key(scope, name, keyed)
}
