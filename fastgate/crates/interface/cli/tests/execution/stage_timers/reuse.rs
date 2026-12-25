//! A mixed run rechecks hits together after its fresh commands have ended.
use super::*;

fn mixed() -> Value {
    let s = Sample::new();
    crate::common::write_project(
        s.dir.path().join("fastgate.toml"),
        r#"
[step.setup]
command = ["true"]
[target.single]
runner = "command"
command = ["true"]
parallel = false
[target.bundle]
needs = ["setup"]
runner = "parts"
parts = ["one", "two"]
[target.one]
selection = "opt-in"
runner = "command"
command = ["true"]
parallel = false
[target.two]
selection = "opt-in"
runner = "command"
command = ["true"]
parallel = true
[target.fresh]
needs = ["setup"]
runner = "command"
command = ["true"]
cache-inputs = "never"
"#,
    )
    .unwrap();
    commit(s.dir.path(), "a mixed run with distinct grants");
    let fixture = Fixture { sample: s };
    let run =
        || fixture.run_json_args(&["run", "--cache", "--json"], &[crate::common::FIXED_QUEUE]);
    run();
    let warm = run();
    assert!(target(&warm, "single")["reused"].is_object(), "{warm}");
    assert!(
        target(&warm, "bundle")["parts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| !p["reused"].is_null()),
        "{warm}"
    );
    warm
}

#[test]
fn final_recheck_batches_distinct_grants() {
    let doc = mixed();
    let stages = doc["stages"].as_array().unwrap();
    // The fresh peer requires setup, so the two hits in the bundle have
    // real worker grants while the independent hit settles up front.
    // Coordinator, shared setup, two part workers and the fresh worker.
    assert_eq!(doc["counts"]["worker_processes"], 5);
    let ended = stages
        .iter()
        .find(|row| row["name"] == "command_run")
        .unwrap()["end_ms"]
        .as_f64()
        .unwrap();
    let after = |row: &&Value| {
        row["start_ms"].as_f64().unwrap() >= ended && row["process"] == "coordinator"
    };
    let count = |name: &str| {
        stages
            .iter()
            .filter(after)
            .filter(|row| row["name"] == name)
            .count()
    };
    assert_eq!(count("coordinator_reuse"), 1);
    assert_eq!(count("cache_decide_all"), 1);
    assert_eq!(count("cache_before_snapshot"), 3);
    assert_eq!(count("cache_confirm_snapshot"), 3);
    assert_eq!(count("cache_checkout_list"), 2);
}

#[test]
fn final_recheck_exposes_git_walk_and_stamp_work() {
    let doc = mixed();
    let stages = doc["stages"].as_array().unwrap();
    let last = stages
        .iter()
        .rfind(|s| s["name"] == "coordinator_reuse")
        .unwrap();
    for name in [
        "git",
        "cache_ignored_list",
        "cache_ignored_walk",
        "cache_checkout_stamps",
        "cache_ignored_stamps",
        "cache_input_stamps",
    ] {
        assert!(
            stages.iter().any(|s| s["name"] == name
                && s["process"] == "coordinator"
                && s["start_ms"].as_f64() >= last["start_ms"].as_f64()
                && s["end_ms"].as_f64() <= last["end_ms"].as_f64()),
            "missing {name}"
        );
    }
}

fn stepped_hits(split: bool) -> Value {
    let s = Sample::new();
    let mut project = String::from(
        r#"
[step.setup]
command = ["true"]
[target.plain]
reads = ["a/input"]
runner = "command"
command = ["true"]
needs = ["setup"]
[target.triplet]
runner = "parts"
parts = ["left", "middle", "right"]
needs = ["setup"]
[target.fresh]
runner = "command"
command = ["true"]
cache-inputs = "never"
"#,
    );
    s.write(".gitignore", "/a/\n/b/\n");
    s.write("a/input", "a");
    s.write("b/input", "b");
    for part in ["left", "middle", "right"] {
        let input = if split && part == "right" { "b" } else { "a" };
        project.push_str(&format!(
            "\n[target.{part}]\nreads=['{input}/input']\nselection='opt-in'\nrunner='command'\ncommand=['true']\n"
        ));
    }
    crate::common::write_project(s.dir.path().join("fastgate.toml"), project).unwrap();
    s.write(".fastignore", "/a/\n/b/\n");
    commit(
        s.dir.path(),
        "one recipe shared between a whole target and three parts",
    );
    let fixture = Fixture { sample: s };
    let run =
        || fixture.run_json_args(&["run", "--cache", "--json"], &[crate::common::FIXED_QUEUE]);
    run();
    let doc = run();
    assert!(doc["steps"].as_array().unwrap().is_empty(), "{doc}");
    assert_eq!(target(&doc, "plain")["reused"]["passed"], 1, "{doc}");
    assert_eq!(target(&doc, "triplet")["reused"]["passed"], 3, "{doc}");
    if split {
        fixture.sample.write("b/input", "edited");
        let next = run();
        let parts = target(&next, "triplet")["parts"].as_array().unwrap();
        for part in parts {
            assert_eq!(part["reused"].is_null(), part["name"] == "right", "{next}");
        }
        assert_eq!(target(&next, "plain")["reused"]["passed"], 1, "{next}");
    }
    doc
}

#[test]
fn one_file_inventory_per_stage_serves_all_the_shared_hits() {
    let doc = stepped_hits(false);
    let stages = doc["stages"].as_array().unwrap();
    let count = |name: &str| {
        stages
            .iter()
            .filter(|row| row["name"] == name && row["process"] == "coordinator")
            .count()
    };
    // One decision before the fresh command, one recheck at the end.
    // Each takes an initial and an independent confirmation inventory. The step names no `inputs`,
    // so each initial look walks the whole checkout too, beside what the boundary counts.
    assert_eq!(count("cache_ignored_walk"), 6, "{}", doc["counts"]);
    assert_eq!(count("cache_checkout_list"), 4);
    assert_eq!(count("cache_decide_all"), 2);
    assert_eq!(
        doc["counts"]["worker_processes"], 2,
        "only the coordinator and the fresh worker"
    );
    assert_eq!(
        doc["counts"]["input_snapshots"], 4,
        "one file proof per independent look"
    );
}

#[test]
fn a_distinct_declared_read_gets_its_own_snapshot_and_recheck() {
    let doc = stepped_hits(true);
    assert_eq!(
        doc["counts"]["input_snapshots"], 8,
        "two input sets at four independent looks"
    );
}

/// Two hits read one ignored folder, and a third reads it and another: two sets of filters, each
/// walked at every look, over the same folder.
fn asymmetric_hits() -> Value {
    let s = Sample::new();
    let mut project = String::from(
        r#"
[step.setup]
command = ["true"]
[target.plain]
reads = ["a/input"]
runner = "command"
command = ["true"]
needs = ["setup"]
[target.triplet]
runner = "parts"
parts = ["left", "middle", "right"]
needs = ["setup"]
[target.fresh]
runner = "command"
command = ["true"]
cache-inputs = "never"
"#,
    );
    s.write(".gitignore", "/a/\n/b/\n");
    s.write("a/input", "a");
    s.write("a/more/deeper", "a");
    s.write("b/input", "b");
    for part in ["left", "middle", "right"] {
        let reads = match part {
            "right" => "['a/input', 'a/more/deeper', 'b/input']",
            _ => "['a/input', 'a/more/deeper']",
        };
        project.push_str(&format!(
            "\n[target.{part}]\nreads={reads}\nselection='opt-in'\nrunner='command'\ncommand=['true']\n"
        ));
    }
    crate::common::write_project(s.dir.path().join("fastgate.toml"), project).unwrap();
    commit(s.dir.path(), "parts whose reads share one ignored folder");
    let fixture = Fixture { sample: s };
    let run =
        || fixture.run_json_args(&["run", "--cache", "--json"], &[crate::common::FIXED_QUEUE]);
    run();
    let doc = run();
    assert_eq!(target(&doc, "plain")["reused"]["passed"], 1, "{doc}");
    assert_eq!(target(&doc, "triplet")["reused"]["passed"], 3, "{doc}");
    doc
}

#[test]
fn each_look_reads_a_shared_ignored_folder_once_for_every_filter() {
    let doc = asymmetric_hits();
    let counts = &doc["counts"];
    let stages = doc["stages"].as_array().unwrap();
    let count = |name: &str| {
        let rows = stages.iter();
        let rows = rows.filter(|row| row["name"] == name && row["process"] == "coordinator");
        rows.count()
    };
    // One decision before the fresh command and one recheck at the end, each with an initial and
    // an independent confirmation look. Git lists what it ignores once a look.
    assert_eq!(count("cache_checkout_list"), 4, "{counts}");
    assert_eq!(count("cache_decide_all"), 2, "{counts}");
    assert_eq!(counts["ignored_inventories"], 4, "{counts}");
    // Three sets of filters, each walked within the boundary at every look, and in the whole
    // checkout at each decision's first one, because the step names no `inputs`.
    assert_eq!(counts["ignored_walks"], 18, "{counts}");
    // The walks of one look share each folder they list: five a look, however many filters.
    assert_eq!(counts["ignored_folder_reads"], 20, "{counts}");
    // Each phase of a walk folds into one row whose calls count the walks, with no row per file.
    for phase in WALK_PHASES {
        let rows: Vec<_> = stages
            .iter()
            .filter(|row| row["name"] == phase && row["process"] == "coordinator")
            .collect();
        assert_eq!(rows.len(), 1, "{phase}");
        assert_eq!(rows[0]["calls"], 18, "{phase}");
        assert!(rows[0]["total_ms"].as_f64().is_some(), "{phase}");
    }
    // One row per filter within each look's observation: its calls count the walks it served.
    let filters: Vec<_> = stages
        .iter()
        .filter(|row| row["name"] == "cache_ignored_walk_filter" && row["process"] == "coordinator")
        .collect();
    let served: u64 = filters
        .iter()
        .map(|row| row["calls"].as_u64().unwrap())
        .sum();
    assert_eq!(served, 18, "{filters:?}");
    let looks: std::collections::BTreeSet<_> = filters
        .iter()
        .map(|row| row["target"].as_str().unwrap().split_once(':').unwrap().0)
        .collect();
    assert_eq!(looks.len(), 4, "{filters:?}");
    assert_eq!(
        filters.len(),
        18,
        "six and three filters a look: {filters:?}"
    );
}

const WALK_PHASES: [&str; 11] = [
    "cache_ignored_walk_proofs",
    "cache_ignored_walk_loose",
    "cache_ignored_walk_list",
    "cache_ignored_walk_keep_entry",
    "cache_ignored_walk_children",
    "cache_ignored_walk_node_packages",
    "cache_ignored_walk_python",
    "cache_ignored_walk_empty_folders",
    "cache_ignored_walk_explicit_reads",
    "cache_ignored_walk_node_above",
    "cache_ignored_walk_linked_folders",
];

#[test]
fn cold_parts_have_no_recipient_for_either_worker_handoff() {
    // Three projects of one boundary, so its group has a part for each.
    let sample = Sample::with_config(&[(
        "boundaries/all.yaml",
        "language: rust\npaths: [alpha/**, beta/**, gamma/**]\nlint: false\nformat: false\n\
         typecheck: false\ntest: { unit: { programs: [lib] } }\n",
    )]);
    let root = sample.dir.path();
    for name in PACKAGES {
        let source = format!("#[test]\nfn ok_{name}() {{}}\n");
        write_crate(root, name, "[workspace]\n", &source);
        generate_lockfile(&root.join(name));
    }
    sample.write(".gitignore", "target\n");
    commit(root, "one group of three projects");
    let fixture = Fixture { sample };
    let cold = fixture.run_json_args(&["run", "--cache", "--json"], &[crate::common::FIXED_QUEUE]);
    let parts = target(&cold, "all.unit")["parts"].as_array();
    assert_eq!(parts.unwrap().len(), 3, "{cold}");
    assert!(has_stage(&cold, "coordinator_reuse"));
    let writes: Vec<_> = ["cache_export_metadata", "cache_export_before"]
        .into_iter()
        .filter(|name| has_stage(&cold, name))
        .collect();
    assert!(writes.is_empty(), "unused handoffs: {writes:?}");
}
