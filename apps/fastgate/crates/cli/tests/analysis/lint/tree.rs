//! Exercise native shadow publication with a real recorder and a deterministic checker.

use super::{RUFF, configure};
use crate::common::{Sample, code, fx_shadow, git, guard_off, warm::until_hit};
use fastgate_answer::{Coarse, Stamp};
use fastgate_home::{Home, Located, ProjectId, Source};
use fastgate_passes::{Batch, Checkout, Found, SealRead, Store};
use fastgate_tree::{Ask, Check, Coverage, Digest, Label, PassRecord, Root, Shape};
use serde_json::Value;
use std::time::{Duration, Instant};
use std::{collections::BTreeSet, fs, io::Write, path::Path};

const VERSION_INPUT: &str = "app/version.txt";
const SOURCES: [&str; 2] = ["app/a.py", "app/b.py"];
const TYPECHECK: &str = r#"
[[gate-coverage-exempt]]
paths = ["app/*.py"]
rungs = ["typecheck"]
reason = "This fixture's Python files are covered by Ruff on the lint rung."

[target.fixture-types]
reads = ["app/types.ts"]
runner = "tsc"
rung = "typecheck"
version = "7.0.2"
root = "app"
executable = "./tsc"
launcher = ["sh"]
project-file = "tsconfig.json"
"#;
const TSC: &str = r#"
case "$1" in --version) echo 'Version 7.0.2'; exit 0 ;; esac
case "$*" in *--showConfig*) echo '{"compilerOptions":{}}'; exit 0 ;; esac
read -r source < types.ts || exit 2
printf '%s\n' "$PWD/types.ts"
"#;

fn sample(read_sources: bool) -> Sample {
    let sample = configured_sample(read_sources);
    fx_shadow::enable(&sample);
    sample
}

fn configured_sample(read_sources: bool) -> Sample {
    let sample = configure(Sample::in_target_dir());
    let root = sample.dir.path();
    let tool = RUFF
        .lines()
        .filter(|line| !line.contains("calls.log"))
        .collect::<Vec<_>>()
        .join("\n")
        .replace(
            "echo 'ruff 0.17.6'",
            "read -r version < version.txt && echo \"ruff $version\"",
        )
        .replace(
            "grep -q bad \"$file\"",
            if read_sources {
                "read -r word < \"$file\" && [ \"$word\" = bad ]"
            } else {
                "false"
            },
        );
    fs::write(root.join("app/ruff"), tool).unwrap();
    fs::write(root.join(VERSION_INPUT), "0.17.6\n").unwrap();
    fs::write(root.join(SOURCES[1]), "clean\n").unwrap();
    fs::write(root.join("app/tsc"), TSC).unwrap();
    fs::write(root.join("app/tsconfig.json"), "{}").unwrap();
    fs::write(root.join("app/types.ts"), "export const value = 1;\n").unwrap();
    let config = root.join("fastgate.toml");
    let content = fs::read_to_string(&config).unwrap();
    fs::write(config, format!("{content}\n{TYPECHECK}")).unwrap();
    let mut ignore = fs::OpenOptions::new()
        .append(true)
        .open(root.join(".gitignore"))
        .unwrap();
    writeln!(ignore, "{VERSION_INPUT}").unwrap();
    git(root, &["add", ".gitignore", "fastgate.toml", "app"]);
    git(root, &["commit", "-qm", "prepare the recorded checker"]);
    fs::write(root.join(SOURCES[0]), "changed\n").unwrap();
    fs::write(root.join(SOURCES[1]), "also changed\n").unwrap();
    settle_version_input(root);
    sample
}

fn settle_version_input(root: &Path) {
    // The version probe reads an ignored file, so its answer needs a settled stamp.
    let file = fs::File::open(root.join(VERSION_INPUT)).unwrap();
    let stamp = Stamp::of(&file).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !stamp.settled(Coarse::now()) {
        assert!(Instant::now() < deadline, "{VERSION_INPUT} did not settle");
        std::thread::yield_now();
    }
}

fn run(sample: &Sample, args: &[&str], env: &[(&str, &str)], exit: i32) -> Value {
    let defaults = [
        ("PATH", "/usr/bin:/bin"),
        ("FASTGATE_CACHE_SAMPLE_BPS", "0"),
    ];
    let (doc, out) = sample.json_with_closed_inheritance(args, &[&defaults, env].concat());
    assert_eq!(code(&out), exit, "{doc}");
    doc
}

fn lint(sample: &Sample, exit: i32) -> Value {
    run(sample, &["lint", "python"], &[], exit)
}

fn note(doc: &Value) -> &Value {
    note_for(doc, "python")
}

fn native_hit(doc: &Value) -> bool {
    note(doc)["decision"] == "hit"
}

fn pass_stored(doc: &Value) -> bool {
    let note = note(doc);
    note["tree"] == "pass-stored"
        || note["why"]
            .as_str()
            .is_some_and(|why| why.contains(". pass-stored: "))
}

fn note_for<'a>(doc: &'a Value, target: &str) -> &'a Value {
    doc["cache"]
        .as_array()
        .expect("native cache notes")
        .iter()
        .find(|note| note["target"] == target)
        .unwrap_or_else(|| panic!("no {target} cache note: {doc}"))
}

fn project(sample: &Sample) -> ProjectId {
    ProjectId::from_git_common_dir(&sample.dir.path().join(".git"))
}

fn store(sample: &Sample) -> Option<Store> {
    let home = Home::open(&Located {
        path: sample.home.path().join("fastgate"),
        source: Source::Variable,
    })
    .unwrap();
    fastgate_reuse::open_existing_store(&home, &project(sample)).unwrap()
}

fn seal(sample: &Sample, store: &Store) -> SealRead {
    let checkout = Checkout::of(sample.dir.path()).unwrap();
    store.read_seal(&checkout).unwrap()
}

fn pass_inputs(sample: &Sample, store: &Store) -> (PassRecord, Shape, Coverage) {
    let SealRead::Found(seal) = seal(sample, store) else {
        panic!("the warmed checker wrote no valid checkout seal");
    };
    let segments = store.segments().unwrap();
    let hit = (0..seal.units())
        .find_map(|index| {
            let key = Digest(seal.unit(index).unwrap().k);
            match segments.pass(&key).unwrap() {
                Found::Pass(hit)
                    if hit
                        .record
                        .version
                        .as_deref()
                        .is_some_and(|v| v.contains("0.17.6")) =>
                {
                    Some(hit)
                }
                _ => None,
            }
        })
        .expect("the sealed Ruff key has an authenticated pass");
    let shape = segments.shape(&hit.record.shape).unwrap();
    let coverage = segments.coverage(&hit.record.coverage).unwrap().unwrap();
    (hit.record, shape, coverage)
}

fn check_coverage_and_probe(sample: &Sample, store: &Store) {
    let (pass, shape, coverage) = pass_inputs(sample, store);
    let check = Check::new("ruff", "check", "lint").unwrap();
    let labels: BTreeSet<_> = SOURCES
        .map(|path| Label::new(Root::Checkout, path.as_bytes()).unwrap())
        .into_iter()
        .collect();
    assert_eq!(coverage.rows().count(), 1);
    assert_eq!(coverage.labels(&check), Some(&labels));
    coverage.check(&shape).unwrap();
    assert_eq!(pass.counts.checked, 2);
    assert!(pass.version.unwrap().contains("0.17.6"));
    let probe = Label::new(Root::Checkout, VERSION_INPUT.as_bytes()).unwrap();
    assert!(shape.ask(shape.find(&probe).unwrap()).contains(Ask::READ));
}

fn gate(sample: &Sample, flags: &[&str], env: &[(&str, &str)]) -> Value {
    let args = [&["gate", "--all"][..], flags].concat();
    let doc = run(sample, &args, env, 0);
    doc["rungs"][0]["details"].clone()
}

#[test]
fn shadow_gate_stores_the_shape_then_exact_coverage_and_predicts_the_fresh_verdict() {
    if guard_off() {
        return;
    }
    let sample = sample(true);
    let first = gate(&sample, &[], &[]);
    assert_eq!(note(&first)["tree"], "shape-only", "{first}");
    let initial = store(&sample).expect("the first gate published a shape");
    assert!(!initial.segments().unwrap().is_empty());
    let second = gate(&sample, &[], &[]);
    assert_eq!(note(&second)["tree"], "pass-stored", "{second}");
    check_coverage_and_probe(&sample, &store(&sample).unwrap());
    for _ in 0..2 {
        let fresh = gate(&sample, &[], &[]);
        assert_eq!(note(&fresh)["comparison"], "agreed", "{fresh}");
        assert_eq!(note(&fresh)["decision"], "miss", "{fresh}");
        assert_eq!(note(&fresh)["tree"], "not-stored", "{fresh}");
        assert_eq!(fresh["units"][0]["status"], "passed");
    }
}

#[test]
fn a_tree_hit_credits_full_scope_for_a_changed_gate() {
    if guard_off() {
        return;
    }
    let sample = configured_sample(true);
    fx_shadow::enable_reuse(&sample);
    until_hit(3, || gate(&sample, &[], &[]), native_hit);

    let changed = run(&sample, &["gate", "--changed"], &[], 0);
    let lint = &changed["rungs"][0]["details"];
    assert_eq!(note(lint)["decision"], "hit", "{changed}");
    assert_eq!(lint["units"][0]["checked"], 2, "{changed}");
    assert!(note(lint)["lane"].is_string(), "{changed}");
    assert!(note(lint)["validate_ms"].is_number(), "{changed}");
}

#[test]
fn a_completed_failing_native_check_refuses_its_strong_key() {
    let sample = sample(true);
    until_hit(2, || lint(&sample, 0), pass_stored);
    let store = store(&sample).unwrap();
    let (earlier, _, _) = pass_inputs(&sample, &store);
    fs::write(sample.dir.path().join(SOURCES[1]), "bad\n").unwrap();
    let failed = lint(&sample, 1);
    assert_eq!(note(&failed)["tree"], "refused", "{failed}");
    assert_eq!(failed["units"][0]["status"], "failed");
    let folder = store
        .path()
        .join(format!("gen-{}/refused", store.generation()));
    let names: Vec<_> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(names.len(), 1, "{names:?}");
    assert_eq!(names[0].len(), 64);
    assert_ne!(names[0], earlier.key.hex());
    assert!(!store.is_quarantined(&earlier.weak).unwrap());
}

#[test]
fn two_native_checks_in_one_writer_publish_one_segment() {
    let sample = sample(true);
    let config = sample.dir.path().join("fastgate.toml");
    let content = fs::read_to_string(&config).unwrap();
    let other = content
        .split("[target.python]")
        .nth(1)
        .unwrap()
        .split("[target.fixture-types]")
        .next()
        .unwrap();
    fs::write(&config, format!("{content}\n[target.other-python]{other}")).unwrap();
    let first = run(&sample, &["lint"], &[], 0);
    assert_eq!(first["units"].as_array().unwrap().len(), 2, "{first}");
    for target in ["python", "other-python"] {
        assert_eq!(note_for(&first, target)["tree"], "shape-only", "{first}");
    }
    assert_eq!(store(&sample).unwrap().segments().unwrap().len(), 1);
}

#[test]
fn claimed_coverage_without_a_recorded_read_does_not_store_a_pass() {
    let sample = sample(false);
    for _ in 0..2 {
        let doc = lint(&sample, 0);
        assert_eq!(doc["units"][0]["checked"], 2, "{doc}");
        assert_ne!(note(&doc)["tree"], "pass-stored", "{doc}");
    }
    if let Some(store) = store(&sample) {
        assert!(matches!(seal(&sample, &store), SealRead::Absent));
    }
}

#[test]
fn a_passing_checker_with_a_warning_keeps_its_fresh_report_without_a_pass() {
    let sample = sample(true);
    let root = sample.dir.path();
    let tool = root.join("app/ruff");
    let script = fs::read_to_string(&tool)
        .unwrap()
        .replace(r#""code":"F401""#, r#""code":"F401","severity":"warning""#)
        .replace("exit_code=1", "exit_code=0");
    fs::write(&tool, script).unwrap();
    fs::write(root.join(SOURCES[1]), "bad\n").unwrap();
    lint(&sample, 0);
    let doc = lint(&sample, 0);
    assert_eq!(doc["units"][0]["findings"][0]["level"], "warning", "{doc}");
    assert_ne!(note(&doc)["tree"], "pass-stored", "{doc}");
}

#[test]
fn an_inventory_dependency_missing_from_the_trace_refuses_the_pass() {
    let sample = sample(true);
    let root = sample.dir.path();
    fs::write(root.join("app/types.ts"), "export const value = 2;\n").unwrap();
    fs::write(
        root.join("app/external.d.ts"),
        "declare const external: string;\n",
    )
    .unwrap();
    fs::write(
        root.join("app/tsc"),
        TSC.replace(
            "\"$PWD/types.ts\"",
            "\"$PWD/types.ts\" \"$PWD/external.d.ts\"",
        ),
    )
    .unwrap();
    let doc = run(&sample, &["typecheck", "fixture-types"], &[], 0);
    let note = note_for(&doc, "fixture-types");
    assert!(
        note["why"].as_str().unwrap().contains("tool witness names"),
        "{doc}"
    );
    assert_ne!(note["tree"], "pass-stored", "{doc}");
}

#[test]
fn a_shadow_disagreement_is_visible_and_keeps_the_fresh_passing_verdict() {
    let sample = sample(true);
    until_hit(2, || lint(&sample, 0), pass_stored);
    seed_wrong_count(&sample);
    let doc = lint(&sample, 0);
    assert_eq!(note(&doc)["comparison"], "disagreed", "{doc}");
    assert_eq!(note(&doc)["decision"], "miss", "{doc}");
    assert_eq!(doc["units"][0]["files"], 2, "{doc}");
    assert_eq!(doc["units"][0]["status"], "passed");
}

fn seed_wrong_count(sample: &Sample) -> Digest {
    let original = store(sample).unwrap();
    let (mut pass, shape, coverage) = pass_inputs(sample, &original);
    original.reset().unwrap();
    let store = store(sample).unwrap();
    // A signed sample for the same inputs claims a different checker count.
    pass.counts.files += 1;
    let weak = pass.weak;
    let attempt = store.begin(&weak).unwrap();
    let mut batch = Batch::new();
    batch.pass(pass, &shape, &coverage).unwrap();
    store.publish(&batch, &[&attempt]).unwrap().unwrap();
    attempt.end().unwrap();
    weak
}

#[test]
fn a_sample_that_disagrees_quarantines_the_native_recipe() {
    let sample = configured_sample(true);
    fx_shadow::enable_reuse(&sample);
    let args = ["lint", "python"];
    let env = [("FASTGATE_CACHE_SAMPLE_BPS", "10000")];
    until_hit(2, || run(&sample, &args, &env, 0), pass_stored);
    let weak = seed_wrong_count(&sample);

    let fresh = run(&sample, &args, &env, 0);
    assert_eq!(note(&fresh)["decision"], "miss", "{fresh}");
    assert_eq!(fresh["units"][0]["files"], 2, "{fresh}");
    let store = store(&sample).unwrap();
    assert!(store.is_quarantined(&weak).unwrap(), "{fresh}");
    let repeated = run(&sample, &args, &env, 0);
    assert_eq!(note(&repeated)["decision"], "miss", "{repeated}");
}

#[test]
fn a_native_hit_is_bound_to_an_umask_read_by_a_syscall() {
    let sample = configured_sample(true);
    fx_shadow::enable_reuse(&sample);
    let tool = sample.dir.path().join("app/ruff");
    let script = fs::read_to_string(&tool).unwrap();
    let query = r#"
case " $* " in
    *" --version "* | *" --show-files "*) ;;
    *) if [ "$(umask)" = 0077 ]; then exit 13; fi ;;
esac
"#;
    fs::write(&tool, format!("{query}\n{script}")).unwrap();

    let args = ["lint", "python"];
    let env = [
        ("PATH", "/usr/bin:/bin"),
        ("FASTGATE_CACHE_SAMPLE_BPS", "0"),
    ];
    until_hit(
        3,
        || {
            let (doc, out) = sample.json_with_umask(&args, &env, 0o022);
            assert_eq!(code(&out), 0, "{doc}");
            doc
        },
        native_hit,
    );
    let (fresh, out) = sample.json_with_umask(&["lint", "python", "--no-cache"], &env, 0o077);
    assert_eq!(code(&out), 3, "{fresh}");
    let (changed, out) = sample.json_with_umask(&args, &env, 0o077);
    assert_eq!(code(&out), 3, "{changed}");
    assert_eq!(note(&changed)["decision"], "miss", "{changed}");
}

#[test]
fn a_sanitizer_launch_keeps_its_fresh_result_and_publishes_no_segment() {
    let sample = sample(true);
    let doc = run(
        &sample,
        &["lint", "python"],
        &[("LSAN_OPTIONS", "detect_leaks=1")],
        0,
    );
    assert_eq!(doc["units"][0]["status"], "passed");
    assert_eq!(note(&doc)["tree"], "not-recorded", "{doc}");
    assert!(store(&sample).is_none_or(|store| store.segments().unwrap().is_empty()));
}

#[test]
fn gate_bypasses_leave_no_tree_store() {
    if guard_off() {
        return;
    }
    let sample = sample(true);
    gate(&sample, &["--no-cache"], &[]);
    assert!(store(&sample).is_none());
    gate(&sample, &[], &[("CTL_MERGE", "1")]);
    assert!(store(&sample).is_none());
}

#[test]
fn the_warm_tree_is_bypassed_by_merge_and_no_cache_and_stays_behind_off() {
    if guard_off() {
        return;
    }
    let sample = configured_sample(true);
    fx_shadow::enable_reuse(&sample);
    until_hit(3, || gate(&sample, &[], &[]), native_hit);

    let pass = store(&sample).unwrap();
    let segments = pass.segments().unwrap().len();
    for run in [
        gate(&sample, &["--no-cache"], &[]),
        gate(&sample, &[], &[("CTL_MERGE", "1")]),
    ] {
        assert!(run["units"][0]["millis"].as_u64().unwrap() > 0, "{run}");
        if let Some(notes) = run["cache"].as_array() {
            assert!(notes.iter().all(|note| note["decision"] != "hit"), "{run}");
        }
    }
    let config = sample.home.path().join("fastgate/fastgate.toml");
    let settings = fs::read_to_string(&config).unwrap();
    fs::write(config, settings.replace("tree = 'on'", "tree = 'off'")).unwrap();
    let rollback = gate(&sample, &[], &[]);
    assert!(
        rollback["cache"]
            .as_array()
            .is_none_or(|notes| notes.is_empty()),
        "{rollback}"
    );
    assert_eq!(pass.segments().unwrap().len(), segments);
}

#[test]
fn an_unopened_fifo_does_not_block_a_proved_native_pass() {
    let sample = configured_sample(true);
    fx_shadow::enable_reuse(&sample);
    let pipe = sample.dir.path().join("unused.pipe");
    assert!(
        std::process::Command::new("/usr/bin/mkfifo")
            .arg(pipe)
            .status()
            .unwrap()
            .success()
    );
    until_hit(2, || lint(&sample, 0), pass_stored);
    let repeat = lint(&sample, 0);
    assert_eq!(note(&repeat)["decision"], "hit", "{repeat}");
}

#[test]
fn an_unreadable_publication_folder_keeps_the_checkers_verdict() {
    use std::os::unix::fs::PermissionsExt;

    let sample = configured_sample(true);
    fx_shadow::enable_reuse(&sample);
    let root = sample.dir.path();
    let blocked = root.join("unreadable-publication");
    fs::create_dir(&blocked).unwrap();
    let directory = fs::File::open(&blocked).unwrap();
    let original = directory.metadata().unwrap().permissions();

    for (source, exit, status) in [("clean\n", 0, "passed"), ("bad\n", 1, "failed")] {
        fs::write(root.join(SOURCES[1]), source).unwrap();
        directory
            .set_permissions(fs::Permissions::from_mode(0o300))
            .unwrap();
        let (doc, output) = sample.json_with_closed_inheritance(
            &["lint", "python"],
            &[
                ("PATH", "/usr/bin:/bin"),
                ("FASTGATE_CACHE_SAMPLE_BPS", "0"),
            ],
        );
        directory.set_permissions(original.clone()).unwrap();

        assert_eq!(code(&output), exit, "{doc}");
        assert_eq!(doc["units"][0]["status"], status, "{doc}");
        let why = note(&doc)["why"].as_str().unwrap();
        assert!(
            why.contains("scan refused") && why.contains("permission"),
            "{doc}"
        );
        assert!(why.contains("unreadable-publication"), "{doc}");
        assert!(
            store(&sample).unwrap().segments().unwrap().is_empty(),
            "{doc}"
        );
    }
}
