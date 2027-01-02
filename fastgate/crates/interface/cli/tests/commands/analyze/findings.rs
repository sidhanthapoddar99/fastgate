//! What is worth doing, at the end of `fastgate analyze`. The rules are tested in
//! `fastgate-analyze`.

use super::{analyze, project, run, same_project, secs};
use crate::common::{Sample, code, stdout};
use serde_json::{Value, json};

/// The findings with their commands taken out, which name the source.
fn without_next(mut findings: Value) -> (Value, Vec<Value>) {
    same_project(&mut findings);
    let rows = findings["first"].as_array_mut().expect("rows");
    let next = rows.iter_mut().map(|row| row["next"].take()).collect();
    (findings, next)
}

#[test]
fn improve_names_the_run_on_few_threads_and_what_held_it_back() {
    use fastgate_base::widths::{Cores, FewThreads};
    let sample = Sample::new();
    let id = "aaaa00000001";
    let root = sample.dir.path().display().to_string();
    let mut test = run(&project(&sample), &root, id, 9);
    test.whole += secs(70);
    test.parts.as_mut().expect("times").tested += secs(70);
    test.targets[0].wall += secs(70);
    test.targets[0].span = Some((secs(4), secs(98)));
    let widths = test.widths.as_mut().expect("record");
    widths.few_threads.push(FewThreads {
        from_ms: 20_000,
        until_ms: 80_000,
        threads: 4,
        most: 24,
        idle: Cores::of(18.0),
        free_bytes: 32 << 30,
        test_bytes: 1 << 30,
    });
    sample.keep(&[test]);
    let (doc, out) = sample.json(&["improve"]);
    assert_eq!(code(&out), 0, "{doc}");
    super::conforms(&sample, &["improve"], &doc);
    let changes = doc["changes"].as_array().expect("changes");
    let row = changes.iter().find(|c| c["cause"] == "few_threads");
    let row = row.unwrap_or_else(|| panic!("{doc}"));
    assert_eq!(row["next"], json!(["fastgate", "analyze", "run", id]));
    let text = stdout(&sample.run(&["improve"]));
    for words in [id, "memory", "18 idle", "32.0 GiB"] {
        assert!(text.contains(words), "{text}");
    }
}

#[test]
fn a_store_and_its_export_have_the_same_findings_and_each_names_a_command_that_works() {
    let sample = Sample::new();
    let (project, root) = (project(&sample), sample.dir.path().display().to_string());
    let made = |id: &str, minutes| {
        let mut run = run(&project, &root, id, minutes);
        run.commit = Some("c0ffee".into());
        run.saved_ms = Some(7);
        run.wait_kind = Some("threads".into());
        run
    };
    sample.keep(&[made("aaaa00000001", 10), made("bbbb00000002", 9)]);
    let folder = tempfile::tempdir().expect("a folder");
    let to = folder.path().display().to_string();
    let (export, out) = sample.json(&["export", "--to", &to]);
    assert_eq!(code(&out), 0, "{export}");
    let zip = export["path"].as_str().expect("a path");
    let (here, next_here) = without_next(analyze(&sample, &[])["findings"].take());
    let (there, next_there) = without_next(analyze(&sample, &["--from", zip])["findings"].take());
    assert_eq!(here, there);
    let rules: Vec<&Value> = (here["first"].as_array().expect("rows").iter())
        .map(|row| &row["rule"])
        .collect();
    assert_eq!(rules, ["sets_the_end", "repeated", "waited_for_threads"]);
    for next in next_here.iter().chain(&next_there) {
        let words: Vec<&str> = (next.as_array().expect("words").iter())
            .map(|word| word.as_str().expect("a word"))
            .collect();
        let out = sample.run(&words[1..]);
        assert_eq!(code(&out), 0, "{words:?}: {}", stdout(&out));
    }
    let text = stdout(&sample.run(&["analyze"]));
    for said in [
        "What is worth doing, the most hours first",
        "  1. t set the end of 2 of 2 runs",
        "     at most: ",
        "     counted twice: up to ",
        "     more: fastgate analyze run bbbb00000002",
    ] {
        assert!(text.contains(said), "{said}: {text}");
    }
}

#[test]
fn a_temporary_project_is_left_out_of_an_answer_about_several_and_its_time_is_told() {
    // A folder for temporary files that never holds the sample's home, as the first one that lies in
    // memory can: one that holds the account's home does not count.
    let sample = Sample::on_disk_at(std::path::Path::new("/var/tmp"));
    let (here, root) = (project(&sample), sample.dir.path().display().to_string());
    let mut long = run(&here, &root, "aaaa00000001", 9);
    long.whole = secs(900);
    long.targets[0].span = Some((secs(3), secs(890)));
    sample.keep(&[long, run("shop", "/code/shop/main", "bbbb00000002", 8)]);
    let doc = analyze(&sample, &["--all-projects"]);
    let findings = &doc["findings"];
    let left_out = json!({"projects": 1, "runs": 1, "time_ms": 900_000});
    assert_eq!(findings["temporary"], left_out);
    let rows = findings["first"].as_array().expect("rows");
    assert!(!rows.is_empty());
    assert!(rows.iter().all(|row| row["project"] == "shop"), "{rows:#?}");
    let text = stdout(&sample.run(&["analyze", "--all-projects"]));
    assert!(
        text.contains("left out: 1 project in folders for temporary files"),
        "{text}"
    );
    // Asked for by itself it counts like any other.
    let alone = analyze(&sample, &[]);
    assert_eq!(alone["findings"]["temporary"], Value::Null);
    assert_eq!(alone["findings"]["first"][0]["project"], here.as_str());
}

#[test]
fn a_run_whose_target_does_not_say_when_it_ran_has_an_unknown_end() {
    let sample = Sample::new();
    let (project, root) = (project(&sample), sample.dir.path().display().to_string());
    let mut partly = run(&project, &root, "aaaa00000001", 9);
    partly.targets.push(partly.targets[0].clone());
    partly.targets[1].target = "u".into();
    partly.targets[1].span = None;
    sample.keep(&[partly]);
    let text = stdout(&sample.run(&["analyze", "run", "aaaa00000001"]));
    assert!(text.contains("What set its end: unknown"), "{text}");
    let doc = analyze(&sample, &[]);
    let rows = doc["findings"]["first"].as_array().expect("rows");
    assert!(
        rows.iter().all(|row| row["rule"] != "sets_the_end"),
        "{doc}"
    );
}
