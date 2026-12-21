use super::*;
use std::os::unix::fs::PermissionsExt;

fn fixture() -> Checkout {
    let mut c = Checkout::new(
        vec!["mail".into(), "copy".into(), "plain".into()],
        |_| "note",
    );
    fs::create_dir_all(c.loaded.root.join(".fastgate/resources/team")).unwrap();
    c.write(
        ".fastgate/resources/team/inbox.yaml",
        "kind: container\nimage: mail:1\nport: 80\nhealth: {tcp: true}\nenv: {INBOX: '{endpoint}'}",
    );
    for name in ["mail", "copy"] {
        let file = format!(".fastgate/boundaries/{name}-src.toml");
        let text = fs::read_to_string(c.loaded.root.join(&file)).unwrap();
        c.write(&file, &format!("resources=['inbox']\n{text}"));
    }
    super::super::tests::committed_checkout(&c.loaded.root);
    c.loaded = load(&c.loaded.options).unwrap();
    let bin = c.dir.path().join("bin/docker");
    fs::write(
        &bin,
        r#"#!/bin/sh
set -eu
cd "$(dirname "$0")"
echo "$*" >> calls
case "$1" in
context) echo unix:///run/docker.sock ;;
image) cat sidecar ;;
--host)
    shift 2
    case "$1" in
    info) echo 'engine-1 linux amd64' ;;
    image) printf 'sha256:%s\tlinux\tamd64\t["mail:1"]\t[]\n' "$(cat id)"
        case "$*" in *absent:1*) exit 1 ;; esac ;;
    *) exit 1 ;;
    esac ;;
*) exit 1 ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
    image(&c, 'a');
    c
}

fn image(c: &Checkout, id: char) {
    fs::write(c.dir.path().join("bin/id"), id.to_string().repeat(64)).unwrap();
}

fn reused(c: &Checkout, at: &str, between: impl FnOnce()) -> Vec<String> {
    let lang = StubRust::default();
    let languages = Languages::new().with(&lang);
    let dir = c.claim(at);
    let mut run = c.run(&c.home, &dir, &languages);
    run.decide_all_with(&c.asked(&c.names), between)
        .reused
        .into_keys()
        .collect()
}

#[test]
fn one_inspection_per_observation_and_a_moved_tag_only_invalidates_consumers() {
    let c = fixture();
    c.prime(&c.names);
    let calls = c.dir.path().join("bin/calls");
    fs::write(&calls, "").unwrap();
    assert_eq!(reused(&c, "hit", || {}), ["copy", "mail", "plain"]);
    let calls = fs::read_to_string(calls).unwrap();
    assert_eq!(calls.matches("image inspect").count(), 2, "{calls}");
    assert_eq!(calls.matches("mail:1").count(), 2, "{calls}");
    image(&c, 'b');
    assert_eq!(reused(&c, "moved", || {}), ["plain"]);
}

#[test]
fn image_moves_between_looks_and_before_publication_are_not_passes() {
    let c = fixture();
    c.prime(&c.names);
    assert_eq!(reused(&c, "confirmation", || image(&c, 'b')), ["plain"]);
    let lang = StubRust::default();
    let languages = Languages::new().with(&lang);
    let dir = c.claim("miss");
    let mut run = c.run(&c.home, &dir, &languages);
    let names = &c.names[..2];
    assert!(run.decide_all(&c.asked(names)).reused.is_empty());
    assert!(run.before_handoff().is_none());
    image(&c, 'c');
    let report = run.finish(&passing_report(names), Ok(()));
    assert!(
        report.notes["mail"].why.contains("inbox"),
        "{:?}",
        report.notes["mail"].why
    );
    image(&c, 'b');
    assert_eq!(reused(&c, "after", || {}), ["plain"]);
}

#[test]
fn an_edit_to_a_resource_file_spares_the_unrelated_receipt() {
    let mut c = fixture();
    c.prime(&c.names);
    c.write(".fastgate/resources/team/inbox.yaml","kind: container\nimage: 'mail:1'\nport: 80\nhealth: {tcp: true}\nenv: {INBOX: 'http://{endpoint}'}");
    super::super::tests::committed_checkout(&c.loaded.root);
    c.loaded = load(&c.loaded.options).unwrap();
    assert_eq!(reused(&c, "edit", || {}), ["plain"]);
}

#[test]
fn a_test_owned_image_and_a_resource_each_need_their_own_evidence() {
    let mut c = fixture();
    let path = ".fastgate/boundaries/mail-src.toml";
    let text = fs::read_to_string(c.loaded.root.join(path)).unwrap();
    c.write(
        path,
        &text.replace(
            "[target.mail]",
            "[target.mail]\ncontainer-images=['sidecar:1']",
        ),
    );
    super::super::tests::committed_checkout(&c.loaded.root);
    c.loaded = load(&c.loaded.options).unwrap();
    let sidecar = c.dir.path().join("bin/sidecar");
    fs::write(&sidecar, "sha256:one\n").unwrap();
    c.prime(&c.names);
    assert_eq!(reused(&c, "same", || {}), ["copy", "mail", "plain"]);
    fs::write(&sidecar, "sha256:two\n").unwrap();
    assert_eq!(reused(&c, "owned", || {}), ["copy", "plain"]);
    fs::write(&sidecar, "sha256:one\n").unwrap();
    image(&c, 'c');
    assert_eq!(reused(&c, "resource", || {}), ["plain"]);
}

#[test]
fn resource_hit_rechecks_the_failure_generation() {
    let c = fixture();
    c.prime(&c.names);
    let got = reused(&c, "race", || {
        let lang = StubRust::default();
        let languages = Languages::new().with(&lang);
        let dir = c.claim("concurrent");
        let run = c.run(&c.home, &dir, &languages);
        run.failed(vec![("mail".into(), c.env.clone(), vec![])]);
    });
    assert_eq!(got, ["copy", "plain"]);
}

#[test]
fn missing_image_in_a_batch_does_not_disable_a_known_peer() {
    let mut c = fixture();
    let path = ".fastgate/boundaries/copy-src.toml";
    c.write(
        path,
        &fs::read_to_string(c.loaded.root.join(path))
            .unwrap()
            .replace("inbox", "other"),
    );
    c.write(
        ".fastgate/resources/other.yaml",
        "kind: container\nimage: 'absent:1'\nport: 80\nhealth: {tcp: true}",
    );
    super::super::tests::committed_checkout(&c.loaded.root);
    c.loaded = load(&c.loaded.options).unwrap();
    c.prime(&["mail".into(), "plain".into()]);
    assert_eq!(reused(&c, "partial", || {}), ["mail", "plain"]);
}

fn proved(c: &Checkout, tag: &str) -> BTreeSet<String> {
    let lang = StubRust::default();
    let languages = Languages::new().with(&lang);
    let dir = c.claim(tag);
    let scope = Scope {
        loaded: &c.loaded,
        scoped: &NONE,
        home: &c.home,
        project: &c.project,
        run_id: "plan",
        dir: &dir,
        languages: &languages,
        shadow: false,
        repo: fastgate_workspace::git::Repo::open(&c.loaded.root).unwrap(),
    };
    let Some(mut run) = Run::open(scope, Box::new(|| Some(c.loaded.options.clone())), true) else {
        return BTreeSet::new();
    };
    run.resources.client = Some(c.dir.path().join("bin/docker"));
    run.confirm_consumers(vec![("mail".into(), c.env.clone(), vec![])])
}

#[test]
fn selection_requires_the_same_image_and_the_code_that_earned_the_pass() {
    let c = fixture();
    assert!(proved(&c, "no-record").is_empty());
    c.prime(&c.names);
    assert!(proved(&c, "first").contains("mail"));
    c.write("README.md", "unrelated");
    super::super::tests::committed_checkout(&c.loaded.root);
    assert!(proved(&c, "advanced").contains("mail"));
    image(&c, 'b');
    assert!(proved(&c, "moved").is_empty());
    c.write("note", "local fix");
    let lang = StubRust::default();
    let languages = Languages::new().with(&lang);
    let dir = c.claim("fixed");
    let mut run = c.run(&c.home, &dir, &languages);
    let names = &c.names[..1];
    assert!(run.decide_all(&c.asked(names)).reused.is_empty());
    let result = run.finish(&passing_report(names), Ok(()));
    assert!(
        result.notes["mail"]
            .changed
            .contains(&"resource inbox".to_owned()),
        "{:?}",
        result.notes["mail"]
    );
    assert!(proved(&c, "local").contains("mail"));
    c.write("note", "before\n");
    assert!(proved(&c, "restored").is_empty());
    image(&c, 'a');
    assert!(proved(&c, "older-pass").is_empty());
}

#[test]
fn replaced_client_and_a_changed_ignored_input_each_break_resource_proof() {
    let mut c = fixture();
    let path = ".fastgate/boundaries/mail-src.toml";
    c.write(
        path,
        &fs::read_to_string(c.loaded.root.join(path))
            .unwrap()
            .replace("reads = [", "reads = ['generated', "),
    );
    c.write(".gitignore", "generated\n");
    c.write("generated", "one");
    super::super::tests::committed_checkout(&c.loaded.root);
    c.loaded = load(&c.loaded.options).unwrap();
    c.prime(&c.names);
    assert!(proved(&c, "same").contains("mail"));
    c.write("generated", "two");
    assert!(proved(&c, "other").is_empty());
    c.write("generated", "one");
    assert!(proved(&c, "original").contains("mail"));
    let client = c.dir.path().join("bin/docker");
    let source = fs::read_to_string(&client).unwrap();
    fs::write(client, format!("{source}\n# replacement")).unwrap();
    assert!(proved(&c, "replaced").is_empty());
}

#[test]
fn verification_samples_keep_resource_inputs_and_turn_off_inner_results() {
    let c = fixture();
    c.prime(&c.names);
    let lang = StubRust::default();
    let languages = Languages::new().with(&lang);
    let dir = c.claim("sample");
    let mut run = c.run(&c.home, &dir, &languages);
    run.sample_every_match();
    let result = run.decide_all(&c.asked(&c.names[..1]));
    assert!(result.sampled.contains("mail"));
    assert!(run.pending["mail"].key.parts.contains_key("resource inbox"));
    assert!(
        super::super::tool_replay(&c.loaded.config, "mail", None, Some(&run))
            == crate::contract::ToolReplay::Off
    );
}

#[test]
fn container_memory_invalidates_only_consumers() {
    let mut c = fixture();
    let mut options = c.loaded.options.clone();
    options.home = Some(c.home.root().to_owned());
    let config = c.home.root().join("fastgate.toml");
    fs::write(&config, "[resources]\ncontainer-memory='512MiB'").unwrap();
    c.loaded = load(&options).unwrap();
    assert_eq!(c.loaded.container_memory(), 512 << 20);
    c.prime(&c.names);
    fs::write(config, "[resources]\ncontainer-memory='1GiB'").unwrap();
    c.loaded = load(&options).unwrap();
    assert_eq!(c.loaded.container_memory(), 1 << 30);
    assert_eq!(reused(&c, "memory", || {}), ["plain"]);
}
