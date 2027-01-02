//! A mixed run rechecks hits together after its fresh commands have ended.
use super::*;

fn mixed() -> Value {
    let s = Sample::with_config(&[
        (
            "recipes/setup.yaml",
            "run: [sh, -c, 'mkdir -p made && : > made/ok']\nreads: []\nwrites: [made/ok]\n",
        ),
        (
            "boundaries/api.yaml",
            "\
paths: ['**']
custom:
  single: { type: test, run: ['true'], reads: [], parallel: false }
  one: { type: test, run: ['true'], reads: [], parallel: false, recipes: [setup] }
  two: { type: test, run: ['true'], reads: [], parallel: true, recipes: [setup] }
  fresh: { type: test, run: ['true'], reads: [], reuse: false, recipes: [setup] }
",
        ),
    ]);
    s.write(".gitignore", "/made/\n");
    commit(s.dir.path(), "a mixed run with distinct grants");
    let fixture = Fixture { sample: s };
    let run = || {
        fixture.run_json_args(
            &["run", "--only", "tests", "--cache", "--json"],
            &[crate::common::FIXED_QUEUE],
        )
    };
    run();
    let warm = run();
    for name in ["api.single", "api.one", "api.two"] {
        assert!(target(&warm, name)["reused"].is_object(), "{name}: {warm}");
    }
    warm
}

#[test]
fn final_recheck_batches_distinct_grants() {
    let doc = mixed();
    let stages = doc["stages"].as_array().unwrap();
    // The coordinator and only the fresh worker start; the three hits settle up front and are rechecked together.
    assert_eq!(doc["counts"]["worker_processes"], 2);
    let ended = stages
        .iter()
        .find(|row| row["name"] == "command_run")
        .unwrap()["end_ms"]
        .as_f64()
        .unwrap();
    let after = |row: &&Value| row["start_ms"].as_f64().unwrap() >= ended;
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
                && s["process"] == last["process"]
                && s["start_ms"].as_f64() >= last["start_ms"].as_f64()
                && s["end_ms"].as_f64() <= last["end_ms"].as_f64()),
            "missing {name}"
        );
    }
}

fn stepped_hits(split: bool) -> Value {
    let mut boundary = String::from(
        "\
paths: ['**']
custom:
  plain: { type: test, run: ['true'], reads: ['a/input'], recipes: [setup] }
  fresh: { type: test, run: ['true'], reads: [], reuse: false }
",
    );
    for part in ["left", "middle", "right"] {
        let input = if split && part == "right" { "b" } else { "a" };
        boundary.push_str(&format!(
            "  {part}: {{ type: test, run: ['true'], reads: ['{input}/input'], recipes: [setup] }}\n"
        ));
    }
    let s = Sample::with_config(&[
        (
            "recipes/setup.yaml",
            "run: [sh, -c, 'mkdir -p made && : > made/ok']\nreads: []\nwrites: [made/ok]\n",
        ),
        ("boundaries/api.yaml", &boundary),
    ]);
    s.write(".gitignore", "/a/\n/b/\n/made/\n");
    s.write("a/input", "a");
    s.write("b/input", "b");
    s.write(".fastignore", "/a/\n/b/\n");
    commit(s.dir.path(), "one recipe shared between four checks");
    let fixture = Fixture { sample: s };
    let run = || {
        fixture.run_json_args(
            &["run", "--only", "tests", "--cache", "--json"],
            &[crate::common::FIXED_QUEUE],
        )
    };
    run();
    let doc = run();
    assert!(doc["steps"].as_array().unwrap().is_empty(), "{doc}");
    for name in ["api.plain", "api.left", "api.middle", "api.right"] {
        assert_eq!(target(&doc, name)["reused"]["passed"], 1, "{name}: {doc}");
    }
    if split {
        fixture.sample.write("b/input", "edited");
        let next = run();
        for (name, misses) in [
            ("api.plain", false),
            ("api.left", false),
            ("api.middle", false),
            ("api.right", true),
        ] {
            assert_eq!(
                target(&next, name)["reused"].is_null(),
                misses,
                "{name}: {next}"
            );
        }
    }
    doc
}

#[test]
fn one_file_inventory_per_stage_serves_all_the_shared_hits() {
    let doc = stepped_hits(false);
    let stages = doc["stages"].as_array().unwrap();
    let count = |name: &str| stages.iter().filter(|row| row["name"] == name).count();
    // One decision before the fresh command, one recheck at the end.
    // Each takes an initial and an independent confirmation inventory.
    assert_eq!(count("cache_ignored_walk"), 4, "{}", doc["counts"]);
    assert_eq!(count("cache_checkout_list"), 4);
    assert_eq!(count("cache_decide_all"), 2);
    assert_eq!(
        doc["counts"]["worker_processes"], 2,
        "coordinator plus only the fresh worker"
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

/// Two hits read one ignored folder, and a third reads it and another: three sets of filters, each
/// walked at every look, over the same folder.
fn asymmetric_hits() -> Value {
    let mut boundary = String::from(
        "\
paths: ['**']
custom:
  plain: { type: test, run: ['true'], reads: ['a/input'], recipes: [setup] }
  fresh: { type: test, run: ['true'], reads: [], reuse: false }
",
    );
    for part in ["left", "middle", "right"] {
        let reads = match part {
            "right" => "['a/input', 'a/more/deeper', 'b/input']",
            _ => "['a/input', 'a/more/deeper']",
        };
        boundary.push_str(&format!(
            "  {part}: {{ type: test, run: ['true'], reads: {reads}, recipes: [setup] }}\n"
        ));
    }
    let s = Sample::with_config(&[
        (
            "recipes/setup.yaml",
            "run: [sh, -c, 'mkdir -p made && : > made/ok']\nreads: []\nwrites: [made/ok]\n",
        ),
        ("boundaries/api.yaml", &boundary),
    ]);
    s.write(".gitignore", "/a/\n/b/\n/made/\n");
    s.write("a/input", "a");
    s.write("a/more/deeper", "a");
    s.write("b/input", "b");
    commit(s.dir.path(), "checks whose reads share one ignored folder");
    let fixture = Fixture { sample: s };
    let run = || {
        fixture.run_json_args(
            &["run", "--only", "tests", "--cache", "--json"],
            &[crate::common::FIXED_QUEUE],
        )
    };
    run();
    let doc = run();
    for name in ["api.plain", "api.left", "api.middle", "api.right"] {
        assert_eq!(target(&doc, name)["reused"]["passed"], 1, "{name}: {doc}");
    }
    doc
}

#[test]
fn each_look_reads_a_shared_ignored_folder_once_for_every_filter() {
    let doc = asymmetric_hits();
    let counts = &doc["counts"];
    let stages = doc["stages"].as_array().unwrap();
    let count = |name: &str| {
        let rows = stages.iter();
        let rows = rows.filter(|row| row["name"] == name);
        rows.count()
    };
    // One decision before the fresh command and one recheck at the end, each with an initial and
    // an independent confirmation look. Git lists what it ignores once a look. The starter took two
    // looks before them, at `plain` alone, so the first decision leaves that one out.
    assert_eq!(count("cache_checkout_list"), 4, "{counts}");
    assert_eq!(count("cache_decide_all"), 2, "{counts}");
    assert_eq!(counts["ignored_inventories"], 4, "{counts}");
    // Three sets of filters, each walked within the boundary at every look (3 * 4 = 12).
    assert_eq!(counts["ignored_walks"], 12, "{counts}");
    // The walks of one look share each folder they list, however many filters.
    assert!(
        counts["ignored_folder_reads"].as_u64().unwrap() <= 24,
        "{counts}"
    );
    // Each phase of a walk folds into one row per process whose calls count the walks.
    for phase in WALK_PHASES {
        let rows: Vec<_> = stages.iter().filter(|row| row["name"] == phase).collect();
        assert!(!rows.is_empty() && rows.len() <= 2, "{phase}: {rows:?}");
        let calls: u64 = rows.iter().map(|row| row["calls"].as_u64().unwrap()).sum();
        assert_eq!(calls, 12, "{phase}: {rows:?}");
        assert!(
            rows.iter().all(|row| row["total_ms"].as_f64().is_some()),
            "{phase}"
        );
    }
    // One row per filter within each look's observation: its calls count the walks it served.
    let filters: Vec<_> = stages
        .iter()
        .filter(|row| row["name"] == "cache_ignored_walk_filter")
        .collect();
    let served: u64 = filters
        .iter()
        .map(|row| row["calls"].as_u64().unwrap())
        .sum();
    assert_eq!(served, 12, "{filters:?}");
    let looks: std::collections::BTreeSet<_> = filters
        .iter()
        .map(|row| {
            (
                row["process"].as_str().unwrap(),
                row["target"].as_str().unwrap().split_once(':').unwrap().0,
            )
        })
        .collect();
    assert_eq!(looks.len(), 4, "{filters:?}");
    assert_eq!(
        filters.len(),
        12,
        "three filters a look across four looks: {filters:?}"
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
    let cold = fixture.run_json_args(
        &["run", "--only", "tests", "--cache", "--json"],
        &[crate::common::FIXED_QUEUE],
    );
    let parts = target(&cold, "all.unit")["parts"].as_array();
    assert_eq!(parts.unwrap().len(), 3, "{cold}");
    assert!(has_stage(&cold, "coordinator_reuse"));
    let writes: Vec<_> = ["cache_export_metadata", "cache_export_before"]
        .into_iter()
        .filter(|name| has_stage(&cold, name))
        .collect();
    assert!(writes.is_empty(), "unused handoffs: {writes:?}");
}
