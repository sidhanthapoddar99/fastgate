//! Whole test targets publish narrow evidence through the question tree.

mod guards;
mod scratch;
mod signals;
mod stable_temp;
mod supplement;
mod worktrees;

use super::listing;
use crate::common::{
    Sample, code, guard_off, stderr,
    warm::{assert_hit, settle_inputs, until_hit},
};
use fastgate_home::{Home, Located, ProjectId, Source};
use fastgate_passes::{Checkout, Found, SealRead, Store};
use fastgate_tree::Digest;
use serde_json::Value;
use std::{collections::BTreeSet, fs};

const TARGET: &str = r#"[target.t]
runner = "command"
command = ["/bin/sh", "-c", 'read -r input < input.txt && test "$input" != fail']
"#;

fn sample(config: &str) -> Sample {
    let s = Sample::in_target_dir();
    let global = s.home.path().join("fastgate/fastgate.toml");
    let base = fs::read_to_string(&global).unwrap();
    fs::write(&global, format!("{base}\n[cache]\ntree = 'on'\n")).unwrap();
    fs::write(s.dir.path().join("fastgate.toml"), config).unwrap();
    set_input(&s, "A\n");
    s
}

fn set_input(s: &Sample, contents: &str) {
    fs::write(s.dir.path().join("input.txt"), contents).unwrap();
}

fn run(s: &Sample, extra: &[&str], env: &[(&str, &str)], exit: i32) -> Value {
    let args = [&["run", "--cache", "t"][..], extra].concat();
    let defaults = [
        ("PATH", "/usr/bin:/bin"),
        ("FASTGATE_CACHE_SAMPLE_BPS", "0"),
    ];
    let (doc, out) = s.json_with_closed_inheritance(&args, &[&defaults, env].concat());
    assert_eq!(code(&out), exit, "{doc}");
    doc
}

fn store(s: &Sample) -> Option<Store> {
    let home = Home::open(&Located {
        path: s.home.path().join("fastgate"),
        source: Source::Variable,
    })
    .unwrap();
    fastgate_reuse::open_existing_store(&home, &project(s)).unwrap()
}

fn project(s: &Sample) -> ProjectId {
    ProjectId::from_git_common_dir(&s.dir.path().join(".git"))
}

fn sealed_pass_keys(s: &Sample, store: &Store) -> Vec<Digest> {
    let checkout = Checkout::of(s.dir.path()).unwrap();
    let SealRead::Found(seal) = store.read_seal(&checkout).unwrap() else {
        return Vec::new();
    };
    let segments = store.segments().unwrap();
    (0..seal.units())
        .map(|index| Digest(seal.unit(index).unwrap().k))
        .filter(|key| matches!(segments.pass(key).unwrap(), Found::Pass(_)))
        .collect()
}

fn warm(s: &Sample) -> Value {
    until_hit(s, &[], || run(s, &[], &[], 0), target_hit)
}

fn target_hit(doc: &Value) -> bool {
    doc["cache"][0]["decision"] == "hit"
}

fn assert_read_only_hit(
    s: &Sample,
    run: impl FnOnce() -> Value,
    is_hit: impl FnOnce(&Value) -> bool,
) -> Value {
    let before = listing(s.home.path());
    let hit = assert_hit(run(), is_hit);
    assert_eq!(hit["width"], 0, "{hit}");
    let after = listing(s.home.path());
    let changed: BTreeSet<_> = before
        .keys()
        .chain(after.keys())
        .filter(|path| before.get(*path) != after.get(*path))
        .collect();
    assert!(changed.is_empty(), "hit changed fixture home: {changed:?}");
    hit
}

#[test]
fn a_target_revisits_a_prior_pass_without_a_grant_or_writes() {
    if guard_off() {
        return;
    }
    let s = sample(TARGET);
    warm(&s);
    set_input(&s, "B\n");
    settle_inputs(&s, &[]);
    let changed = run(&s, &[], &[], 0);
    assert_eq!(changed["cache"][0]["decision"], "miss", "{changed}");
    warm(&s);
    set_input(&s, "A\n");
    settle_inputs(&s, &[]);
    assert_read_only_hit(&s, || run(&s, &[], &[], 0), target_hit);
}

#[test]
fn a_first_run_teaches_the_shape_and_the_next_records_the_pass() {
    if guard_off() {
        return;
    }
    let s = sample(TARGET);
    settle_inputs(&s, &[]);
    let first = run(&s, &[], &[], 0);
    let initial = store(&s).unwrap_or_else(|| panic!("no tree after the first run: {first}"));
    assert!(!initial.segments().unwrap().is_empty(), "{first}");
    assert!(sealed_pass_keys(&s, &initial).is_empty(), "{first}");
    settle_inputs(&s, &[]);
    let next = run(&s, &[], &[], 0);
    assert_eq!(next["cache"][0]["decision"], "miss", "{next}");
    let saved = store(&s).unwrap();
    assert_eq!(sealed_pass_keys(&s, &saved).len(), 1, "{next}");
}

#[test]
fn a_completed_failed_run_refuses_its_strong_key() {
    if guard_off() {
        return;
    }
    let s = sample(TARGET);
    warm(&s);
    let store = store(&s).expect("a warmed target has a tree");
    let previous = sealed_pass_keys(&s, &store)[0];
    set_input(&s, "fail\n");
    settle_inputs(&s, &[]);
    let failed = run(&s, &[], &[], 1);
    let folder = store
        .path()
        .join(format!("gen-{}/refused", store.generation()));
    let entries: Vec<_> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(entries.len(), 1, "{failed}");
    let refused = entries[0].to_str().unwrap();
    assert_eq!(refused.len(), 64, "{failed}");
    assert_ne!(refused, previous.hex(), "{failed}");
    set_input(&s, "A\n");
    settle_inputs(&s, &[]);
    assert_hit(run(&s, &[], &[], 0), target_hit);
}

#[test]
fn an_unbound_socket_cannot_publish_tree_evidence() {
    if guard_off() {
        return;
    }
    let s = sample(
        r#"[target.t]
runner = "command"
command = ["/usr/bin/perl", "-e", '''
use IO::Socket::UNIX;
use Errno qw(ENOENT);
my $peer = IO::Socket::UNIX->new(Type => SOCK_STREAM(), Peer => "not-bound.sock");
exit(!defined($peer) && $! == ENOENT ? 0 : 2);
''']
"#,
    );
    settle_inputs(&s, &[]);
    let fresh = run(&s, &[], &[], 0);
    assert_eq!(fresh["cache"][0]["decision"], "unkeyable", "{fresh}");
    let why = fresh["cache"][0]["why"].as_str().unwrap();
    assert!(why.contains("network") || why.contains("socket"), "{fresh}");
    assert!(
        store(&s).is_none_or(|store| store.segments().unwrap().is_empty()),
        "{fresh}"
    );
}

#[test]
fn filtered_and_landing_runs_leave_the_target_tree_untouched() {
    if guard_off() {
        return;
    }
    let s = sample(TARGET);
    warm(&s);
    let store = store(&s).expect("a warmed target has a tree");
    let before = listing(store.path());
    for (flags, env) in [
        (&["--filter", "t"][..], &[][..]),
        (&["--case", "t"][..], &[][..]),
        (&[][..], &[("CTL_MERGE", "1")][..]),
    ] {
        let bypassed = run(&s, flags, env, 0);
        assert_eq!(bypassed["cache"][0]["decision"], "bypassed", "{bypassed}");
        assert_eq!(listing(store.path()), before);
    }
}

#[test]
fn ctl_test_binary_reuse_stays_in_the_ordinary_store() {
    if guard_off() {
        return;
    }
    let s = sample(TARGET);
    let lock = fs::File::create(s.dir.path().join(".git/ctl-gate.lock")).unwrap();
    lock.lock().unwrap();
    settle_inputs(&s, &[]);
    let out = s
        .command()
        .args([
            "__ctl-test-cache",
            "fixture",
            "--",
            "/bin/sh",
            "-c",
            "read -r input < input.txt",
        ])
        .env("FASTGATE_CTL_CACHE_JSON", "1")
        .env("FASTGATE_CACHE_SAMPLE_BPS", "0")
        .output()
        .unwrap();
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let ordinary = s
        .home
        .path()
        .join("fastgate/cache")
        .join(project(&s).folder_name())
        .join("results/ordinary-v2");
    assert!(
        fs::read_dir(ordinary).unwrap().any(|entry| {
            let name = entry.unwrap().file_name();
            name.to_string_lossy().starts_with("pass-")
        }),
        "{}",
        stderr(&out)
    );
    assert!(store(&s).is_none(), "{}", stderr(&out));
}
