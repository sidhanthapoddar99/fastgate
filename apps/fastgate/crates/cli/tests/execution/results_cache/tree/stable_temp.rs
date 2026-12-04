//! Recorded command targets take scratch from a private path scoped to their checkout.

use super::{Sample, assert_read_only_hit, guard_off, run, sample, set_input, target_hit, warm};
use crate::common::warm::settle_inputs;
use serde_json::Value;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::PathBuf,
};

const TARGET: &str = r#"[target.t]
runner = "command"
command = ["/usr/bin/perl", "-e", '''
use Fcntl qw(O_CREAT O_EXCL O_WRONLY);
my $tmp = $ENV{TMPDIR} // die "no TMPDIR";
open my $source, '<', 'input.txt' or die "open input: $!";
my $contents = <$source>;
close $source or die "close input: $!";
my $file = "$tmp/mirror";
sysopen my $output, $file, O_WRONLY | O_CREAT | O_EXCL, 0600 or die "create mirror: $!";
print {$output} $contents or die "write mirror: $!";
close $output or die "close mirror: $!";
open my $check, '<', $file or die "open mirror: $!";
<$check> eq $contents or die "mirror contents changed";
close $check or die "close mirror read: $!";
unlink $file or die "remove mirror: $!";
print "fixture-tmpdir=$tmp\n";
''']
"#;

fn observed_temp(doc: &Value) -> PathBuf {
    let path = doc["targets"][0]["log"]
        .as_str()
        .unwrap_or_else(|| panic!("missing target log: {doc}"));
    let log = fs::read_to_string(path).unwrap();
    log.lines()
        .find_map(|line| line.strip_prefix("fixture-tmpdir="))
        .map(PathBuf::from)
        .unwrap_or_else(|| panic!("the target did not report its TMPDIR: {log}"))
}

fn stable_temp(s: &Sample, doc: &Value) -> PathBuf {
    let tmp = observed_temp(doc);
    let prefix = s.home.path().join("fastgate/tmp");
    let relative = tmp.strip_prefix(&prefix).unwrap_or_else(|_| {
        panic!(
            "the recorded command received {} outside the fixture's stable scratch {}",
            tmp.display(),
            prefix.display()
        )
    });
    assert_eq!(relative.components().count(), 2, "{}", tmp.display());
    let meta = fs::symlink_metadata(&tmp).unwrap();
    assert!(meta.is_dir(), "{}", tmp.display());
    assert_eq!(meta.permissions().mode() & 0o7777, 0o700);
    tmp
}

#[test]
fn a_recorded_command_reuses_its_private_path_and_can_hit_without_a_grant() {
    if guard_off() {
        return;
    }
    let s = sample(TARGET);
    settle_inputs(&s, &[]);
    let first = stable_temp(&s, &run(&s, &[], &[], 0));

    set_input(&s, "B\n");
    settle_inputs(&s, &[]);
    let second = run(&s, &[], &[], 0);
    assert!(!target_hit(&second), "{second}");
    assert_eq!(stable_temp(&s, &second), first, "{second}");

    let hit = warm(&s);
    assert_eq!(hit["width"], 0, "{hit}");
    assert_read_only_hit(&s, || run(&s, &[], &[], 0), target_hit);
    assert!(fs::read_dir(&first).unwrap().next().is_none());

    let unrecorded = run(&s, &["--no-cache"], &[], 0);
    let unrecorded = observed_temp(&unrecorded);
    assert!(unrecorded.starts_with("/tmp") && unrecorded != first);
}

#[test]
fn two_checkouts_using_one_fastgate_home_get_different_scratch_paths() {
    if guard_off() {
        return;
    }
    let left = sample(TARGET);
    let right = sample(TARGET);
    let home = left.home.path().join("fastgate");
    settle_inputs(&left, &[]);
    settle_inputs(&right, &[]);
    let a = stable_temp(&left, &run(&left, &[], &[], 0));
    let b = stable_temp(
        &left,
        &run(&right, &[], &[("FASTGATE_HOME", home.to_str().unwrap())], 0),
    );
    assert_ne!(
        a.parent(),
        b.parent(),
        "{} and {}",
        a.display(),
        b.display()
    );
}

#[test]
fn a_symlinked_stable_root_keeps_its_destination_and_runs_uncached() {
    if guard_off() {
        return;
    }
    let s = sample(TARGET);
    let scratch = stable_temp(&s, &warm(&s));
    let destination = s.views.path().join("outside-scratch");
    fs::create_dir(&destination).unwrap();
    let marker = destination.join("owner-witness");
    fs::write(&marker, "outside data").unwrap();
    fs::remove_dir(&scratch).unwrap();
    symlink(&destination, &scratch).unwrap();

    assert_fallback(&s, &scratch);
    assert_eq!(fs::read_link(&scratch).unwrap(), destination);
    assert_eq!(fs::read_to_string(marker).unwrap(), "outside data");
}

#[test]
fn an_unowned_entry_in_stable_scratch_survives_the_uncached_fallback() {
    if guard_off() {
        return;
    }
    let s = sample(TARGET);
    let scratch = stable_temp(&s, &warm(&s));
    let marker = scratch.join("owner-witness");
    fs::write(&marker, "foreign data").unwrap();

    assert_fallback(&s, &scratch);
    assert_eq!(fs::read_to_string(marker).unwrap(), "foreign data");
}

fn assert_fallback(s: &Sample, stable: &std::path::Path) {
    let doc = run(s, &[], &[], 0);
    assert_ne!(doc["width"], 0, "{doc}");
    assert_eq!(doc["cache"][0]["decision"], "unkeyable", "{doc}");
    let why = doc["cache"][0]["why"].as_str().unwrap_or_default();
    assert!(why.contains("scratch") || why.contains("TMPDIR"), "{doc}");
    let tmp = observed_temp(&doc);
    assert!(tmp.starts_with("/tmp") && tmp != stable, "{doc}");
}

#[test]
fn a_recorded_command_can_leave_outputs_and_warm_the_same_scratch() {
    if guard_off() {
        return;
    }
    let target = TARGET.replace("unlink $file or die \"remove mirror: $!\";", "");
    assert_ne!(target, TARGET);
    let s = sample(&target);
    settle_inputs(&s, &[]);
    let fresh = run(&s, &[], &[], 0);
    let scratch = stable_temp(&s, &fresh);
    assert!(fs::read_dir(&scratch).unwrap().next().is_none(), "{fresh}");
    let hit = warm(&s);
    assert!(target_hit(&hit), "{hit}");
}

#[test]
fn replacing_an_empty_stable_root_with_the_same_mode_misses() {
    if guard_off() {
        return;
    }
    let s = sample(TARGET);
    let scratch = stable_temp(&s, &warm(&s));
    fs::rename(&scratch, scratch.with_extension("old")).unwrap();
    fs::create_dir(&scratch).unwrap();
    fs::set_permissions(&scratch, fs::Permissions::from_mode(0o700)).unwrap();
    let fresh = run(&s, &[], &[], 0);
    assert_eq!(fresh["cache"][0]["decision"], "miss", "{fresh}");
    assert_ne!(fresh["width"], 0, "{fresh}");
    assert_eq!(stable_temp(&s, &fresh), scratch);
}
