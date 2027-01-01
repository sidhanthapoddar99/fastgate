//! What a command leaves beside its costs: it comes back as it was written, what nobody knew is
//! still unknown, and an older build shares the store.

use super::*;
use crate::commands::{
    Anchor, BuildUse, By, Changed, Graph, Kept, Listed, Proof, Question, Records, StepCost,
    WindowAsk, case_mark, records, window,
};
use crate::store::{COMMAND_TABLES, RECORDS_SCHEMA};
use std::collections::BTreeSet;

fn write(store: &mut Store, command: &Command, records: &Records, listed: &[Listed]) {
    let ended = Ended {
        command: Some(command),
        records: Some(records),
        listed,
        ..Ended::default()
    };
    record_ended(store, ended).expect("record");
}

fn marks(names: &[&str]) -> BTreeSet<u64> {
    names.iter().map(|name| case_mark(name)).collect()
}

fn cases_of(run: &str, ended_ms: i64, names: &[&str], unproved: &[&str]) -> Listed {
    Listed {
        project: "p".into(),
        run: run.into(),
        target: "t".into(),
        part: None,
        ended_ms,
        whole: true,
        cases: marks(names),
        unproved: marks(unproved),
    }
}

/// That `target` waited so long for the build that `t` made.
fn used(target: &str, waited_ms: u64) -> BuildUse {
    BuildUse {
        target: target.into(),
        maker: "t".into(),
        status: "passed".into(),
        packages: vec!["api".into(), "web".into()],
        start: Duration::from_millis(3_000),
        wall: Duration::from_secs(16),
        cpu: Some(Duration::from_secs(118)),
        waited: Duration::from_millis(waited_ms),
    }
}

/// A record that says all it can.
pub(super) fn full() -> Records {
    Records {
        shared_folder_wait: Some(Duration::from_secs(7)),
        changed: Some(Changed {
            count: 3,
            names: vec!["src/a.rs".into(), "src/b.rs".into()],
        }),
        steps: vec![StepCost {
            kind: Proof::TEST.into(),
            step: "gen".into(),
            status: "passed".into(),
            start: Some(Duration::from_millis(5)),
            wall: Duration::from_secs(2),
            start_wait: Some(Duration::from_millis(1)),
        }],
        proofs: vec![
            // A unit may have the name of a target.
            Proof {
                kind: "lint".into(),
                target: "t".into(),
                work: Some(7),
                ..Proof::default()
            },
            Proof {
                kind: Proof::TEST.into(),
                target: "t".into(),
                part: Some("one".into()),
                work: Some(i64::MAX),
                build: Some("group".into()),
                question: Some(Question {
                    filtered: true,
                    packages: Some(vec!["a".into(), "b".into()]),
                    doctests: Some(false),
                }),
                evidence: Some(0),
                checked: Some(Proof::NOT_STORED.into()),
                checked_why: Some("the config changed".into()),
                first_red: Some(Duration::from_millis(1_500)),
                needs: Some(vec!["gen".into()]),
            },
            Proof {
                kind: Proof::TEST.into(),
                target: "t".into(),
                part: Some("two".into()),
                needs: Some(Vec::new()),
                ..Proof::default()
            },
        ],
        builds: Some(vec![used("one", 14_000), used("two", 0)]),
    }
}

fn kept(dir: &Path, id: &str) -> Option<Kept> {
    let reader = Reader::open(&dir.join("store.sqlite"), MIGRATIONS).expect("reader");
    records(&reader, id).expect("read")
}

#[test]
fn a_record_comes_back_as_it_was_and_what_nobody_knew_stays_unknown() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    let listed = [cases_of("a", NOON + 9, &["x", "y"], &["y"])];
    write(&mut store, &command("a", NOON), &full(), &listed);
    write(
        &mut store,
        &command("b", NOON + 1),
        &Records {
            proofs: vec![Proof {
                target: "t".into(),
                ..Proof::default()
            }],
            ..Records::default()
        },
        &[],
    );
    keep(&mut store, &command("c", NOON + 2));
    let a = kept(dir.path(), "a").expect("a record");
    assert_eq!((a.records, a.cases.as_slice()), (full(), &listed[..]));
    let b = kept(dir.path(), "b").expect("a record");
    assert_eq!(b.records.shared_folder_wait, None, "never zero");
    assert_eq!(b.records.changed, None);
    assert_eq!(b.records.proofs[0].needs, None);
    assert_eq!(b.cases, []);
    assert_eq!(kept(dir.path(), "c"), None, "nobody wrote one");
    assert_eq!(kept(dir.path(), "never"), None);
}

#[test]
fn an_older_build_shares_the_store_and_leaves_no_record() {
    let steps = MIGRATIONS.split_at(RECORDS_SCHEMA as usize - 1).0;
    let dir = tempfile::tempdir().expect("temp");
    let path = dir.path().join("store.sqlite");
    let old = || Store::open_at(&path, steps).expect("the build before");
    write(&mut old(), &command("old", NOON), &full(), &[]);
    assert_eq!(kept(dir.path(), "old"), None, "read without a change");
    let listed = [cases_of("ours", NOON + 9, &["x"], &[])];
    write(
        &mut open(dir.path()),
        &command("ours", NOON + 1),
        &full(),
        &listed,
    );
    let theirs = [cases_of("theirs", NOON + 9, &["x"], &[])];
    write(&mut old(), &command("theirs", NOON + 2), &full(), &theirs);
    assert_eq!(kept(dir.path(), "old"), None);
    assert_eq!(kept(dir.path(), "theirs"), None);
    assert!(kept(dir.path(), "ours").is_some());
    let reader = Reader::open(&path, steps).expect("the build before reads");
    let read = read(&reader, NOW, (Listing::all(5), 5)).expect("read");
    assert_eq!(read.expect("kept").commands.len(), 3);
}

#[test]
fn runs_with_the_same_cases_keep_their_names_once() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    let names: Vec<String> = (0..70).map(|n| format!("suite case_{n}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    for n in 0..20 {
        let id = n.to_string();
        let red: &[&str] = if n % 2 == 0 { &names[..1] } else { &[] };
        let listed = [cases_of(&id, NOON + n, &names, red)];
        write(
            &mut store,
            &command(&id, NOON + n),
            &Records::default(),
            &listed,
        );
    }
    let lists: String = one(
        dir.path(),
        "SELECT count(*) || ' of ' || cases || ', ' || length(names) || ' bytes' FROM case_list",
    );
    assert_eq!(lists, "1 of 70, 420 bytes");
    let red: i64 = one(
        dir.path(),
        "SELECT sum(length(unproved) = 6) FROM command_cases WHERE length(unproved) < 7",
    );
    assert_eq!(red, 10);
    let wider = [&names[..], &["suite another"]].concat();
    let listed = [cases_of("w", NOON + 30, &wider, &[])];
    write(
        &mut store,
        &command("w", NOON + 30),
        &Records::default(),
        &listed,
    );
    let wide = kept(dir.path(), "w").expect("cases alone").cases;
    let narrow = kept(dir.path(), "3").expect("cases alone").cases;
    let shared = wide[0].cases.intersection(&narrow[0].cases).count();
    assert_eq!(shared, 70, "a case has one mark in every list");
}

#[test]
fn a_list_goes_with_the_last_command_that_had_it() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    let days = i64::from(KEEP_DAYS);
    for day in 0..=days {
        let (id, at) = (day.to_string(), NOON + day * DAY);
        // The first day has a list of its own, and every day the common one.
        let common = cases_of(&id, at, &["common"], &[]);
        let own = Listed {
            target: "own".into(),
            ..cases_of(&id, at, &["own"], &[])
        };
        let listed = [common, own];
        let listed = if day == 0 { &listed[..] } else { &listed[..1] };
        write(&mut store, &command(&id, at), &Records::default(), listed);
    }
    cleared(&mut store, days);
    let left: i64 = one(dir.path(), "SELECT count(*) FROM command_run");
    assert_eq!(left, days, "the first day is gone");
    let rows: i64 = one(dir.path(), "SELECT count(*) FROM command_cases");
    assert_eq!(rows, days);
    let lists: i64 = one(dir.path(), "SELECT count(*) FROM case_list");
    assert_eq!(lists, 1, "the common one is as new as its last use");
}

#[test]
fn an_export_holds_the_record_and_not_the_cases() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    let listed = [cases_of("a", NOON + 9, &["x"], &[])];
    write(&mut store, &command("a", NOON), &full(), &listed);
    let reader = Reader::open(&dir.path().join("store.sqlite"), MIGRATIONS).expect("reader");
    let (theirs, unknown) = periods::imported(&periods::dumped(&reader));
    assert_eq!(unknown, [""; 0]);
    let read = records(&theirs, "a").expect("read").expect("a record");
    assert_eq!((read.records, read.cases), (full(), Vec::new()));
}

#[test]
fn an_import_knows_every_table_under_a_command_that_an_export_can_hold() {
    let dir = tempfile::tempdir().expect("temp");
    let _ = open(dir.path());
    // An export leaves blobs out, so a table that needs one cannot be read back.
    let under: String = one(
        dir.path(),
        "SELECT group_concat(t.name, ' ') FROM (SELECT name FROM sqlite_master t
           WHERE type = 'table' AND EXISTS (SELECT 1 FROM pragma_foreign_key_list(t.name)
                         WHERE \"table\" = 'command_run')
             AND NOT EXISTS (SELECT 1 FROM pragma_table_info(t.name) WHERE type = 'BLOB')
           ORDER BY name) t",
    );
    let mut known: BTreeSet<&str> = COMMAND_TABLES.into_iter().collect();
    // Which commands the sums of their days still lack: an import has no sums.
    known.insert("command_unsummed");
    let unknown: Vec<&str> = under.split(' ').filter(|t| !known.contains(t)).collect();
    assert_eq!(unknown, [""; 0], "add it to COMMAND_TABLES");
    assert!(under.contains("command_proof"), "{under}");
}

/// What the list of the newest commands and a window of it show of the records of `id`.
fn graphs(dir: &Path, id: &str) -> Option<Graph> {
    let reader = Reader::open(&dir.join("store.sqlite"), MIGRATIONS).expect("reader");
    let of = |commands: &[Command]| {
        let found = commands.iter().find(|c| c.id == id);
        found.expect("listed").graph.clone()
    };
    let read = read(&reader, NOW, (Listing::all(20), 5)).expect("read");
    let ask = WindowAsk {
        project: None,
        since_ms: NOON - 1,
        by: By::Started,
        largest_first: true,
        find: Vec::new(),
        anchor: Anchor::Top,
        around: 20,
        narrowed: true,
        without: Vec::new(),
    };
    let window = window(&reader, NOW, &ask).expect("read").expect("a window");
    let graph = of(&read.expect("kept").commands);
    assert_eq!(graph, of(&window.runs));
    graph
}

#[test]
fn a_listed_command_says_its_scripts_and_what_each_target_needed_with_its_parts_as_one() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    let part = |name: &str, red: u64, needs: &[&str]| Proof {
        kind: Proof::TEST.into(),
        target: "web".into(),
        part: Some(name.into()),
        first_red: Some(Duration::from_millis(red)),
        needs: Some(needs.iter().map(|s| (*s).to_owned()).collect()),
        ..Proof::default()
    };
    let mut told = full();
    told.proofs.extend([
        part("a", 900, &["gen", "assets"]),
        part("b", 400, &["css", "gen"]),
    ]);
    write(&mut store, &command("a", NOON), &told, &[]);
    keep(&mut store, &command("old", NOON + 2));

    let graph = graphs(dir.path(), "a").expect("a graph");
    assert_eq!(graph.scripts, told.steps);
    assert_eq!(graph.folder_wait, told.shared_folder_wait);
    assert_eq!(graph, Graph::of(&told), "the same before the store has it");
    let targets: Vec<_> = graph
        .targets
        .iter()
        .map(|t| {
            (
                t.kind.as_str(),
                t.target.as_str(),
                t.scripts.clone(),
                t.first_red,
            )
        })
        .collect();
    let names = |names: &[&str]| Some(names.iter().map(|s| (*s).to_owned()).collect());
    let ms = |ms| Some(Duration::from_millis(ms));
    assert_eq!(
        targets,
        [
            ("lint", "t", None, None),
            ("test", "t", names(&["gen"]), ms(1_500)),
            ("test", "web", names(&["gen", "assets", "css"]), ms(400)),
        ],
        "the first red of the parts, and what any of them needs"
    );
    assert_eq!(graphs(dir.path(), "old"), None, "nobody wrote its records");
}

#[test]
fn what_one_part_does_not_say_is_unknown_of_the_whole_target() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    let mut told = full();
    told.proofs[2].needs = None;
    write(&mut store, &command("a", NOON), &told, &[]);
    let graph = graphs(dir.path(), "a").expect("a graph");
    assert_eq!(graph.targets[1].target, "t");
    assert_eq!(graph.targets[1].scripts, None);
}

#[test]
fn a_shared_build_is_one_with_all_who_used_it() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    let mut told = full();
    let mut other = used("one", 300);
    (other.maker, other.start) = ("two".into(), Duration::from_millis(20_000));
    (other.cpu, other.packages) = (None, Vec::new());
    told.builds.as_mut().expect("builds").push(other);
    write(&mut store, &command("a", NOON), &told, &[]);
    let builds = graphs(dir.path(), "a").expect("a graph").builds;
    let builds = builds.expect("it says them");
    let ms = Duration::from_millis;
    let users = |at: usize| builds[at].users.clone();
    assert_eq!(builds.len(), 2);
    assert_eq!(
        users(0),
        [("one".into(), ms(14_000)), ("two".into(), ms(0))]
    );
    assert_eq!((builds[1].maker.as_str(), builds[1].cpu), ("two", None));
    assert_eq!(builds[1].packages, [""; 0], "all of them, by no name");
    let count: i64 = one(dir.path(), "SELECT shared_builds FROM command_run");
    assert_eq!(count, 2);
}

/// A run without a shared build says so, and one that reused everything writes nothing of them.
#[test]
fn no_shared_build_is_not_the_same_as_none_recorded() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    for (at, (id, builds)) in [("none", Some(Vec::new())), ("silent", None)]
        .into_iter()
        .enumerate()
    {
        let told = Records { builds, ..full() };
        write(&mut store, &command(id, NOON + at as i64), &told, &[]);
    }
    let of = |id: &str| graphs(dir.path(), id).expect("a graph").builds;
    assert_eq!(of("none"), Some(Vec::new()));
    assert_eq!(of("silent"), None);
    let recorded = |id: &str| kept(dir.path(), id).expect("a record").records.builds;
    assert_eq!(recorded("none"), Some(Vec::new()));
    assert_eq!(recorded("silent"), None);
    let rows: i64 = one(dir.path(), "SELECT count(*) FROM command_build");
    assert_eq!(rows, 0);
}

#[test]
fn a_previous_pass_requires_the_same_work_evidence_and_an_executed_case() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(dir.path());
    let mut saved = full();
    let proof = &mut saved.proofs[1];
    proof.part = None;
    proof.checked = Some(Proof::STORED.into());
    let mut red = proof.clone();
    red.checked = Some(Proof::RED.into());
    let listed = cases_of("a", NOON + 9, &["x", "y"], &["y"]);
    write(&mut store, &command("a", NOON), &saved, &[listed]);
    let reader = Reader::open(&dir.path().join("store.sqlite"), MIGRATIONS).unwrap();
    let proved =
        |proof: &Proof, at| crate::commands::passed_before(&reader, "p", at, proof).unwrap();
    assert_eq!(proved(&red, NOON + 10), marks(&["x"]));
    assert!(proved(&red, NOON + 9).is_empty());
    let other = |work, evidence| Proof {
        work,
        evidence,
        ..red.clone()
    };
    for different in [
        other(Some(8), red.evidence),
        other(red.work, Some(8)),
        other(red.work, None),
    ] {
        assert!(proved(&different, NOON + 10).is_empty());
    }
}

/// One test that ran on this work, and one that an earlier pass answered.
fn did(work: i64, other: i64) -> Records {
    let proof = |target: &str, work, checked: &str| Proof {
        kind: Proof::TEST.into(),
        target: target.into(),
        work: Some(work),
        evidence: Some(work + 1),
        checked: Some(checked.into()),
        ..Proof::default()
    };
    Records {
        proofs: vec![
            proof("t", work, Proof::STORED),
            proof("u", other, Proof::REUSED),
        ],
        ..Records::default()
    }
}

#[test]
fn only_green_commands_whose_tests_did_the_very_same_work_are_found_the_newest_first() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    let now = did(1, 2);
    type Change = fn(&mut Command, &mut Records);
    let others: [(&str, Change); 10] = [
        ("first", |_, _| ()),
        ("second", |_, records| {
            // Another step of the gate says nothing of the tests.
            records.proofs.push(Proof {
                kind: "lint".into(),
                target: "t".into(),
                ..Proof::default()
            });
        }),
        ("edited a file", |_, records| *records = did(7, 2)),
        ("another test changed", |_, records| *records = did(1, 7)),
        ("other evidence", |_, records| {
            records.proofs[0].evidence = None;
        }),
        ("one test more", |_, records| {
            records
                .proofs
                .extend(did(1, 2).proofs.into_iter().map(|proof| Proof {
                    target: format!("{}-more", proof.target),
                    ..proof
                }));
        }),
        ("both ran", |_, records| {
            records.proofs[1].checked = Some(Proof::STORED.into());
        }),
        ("red", |command, _| command.exit = 1),
        ("a gate", |command, _| command.command = "gate".into()),
        ("another project", |command, _| command.project = "q".into()),
    ];
    for (at, (id, change)) in (0..).zip(others) {
        let (mut command, mut records) = (command(id, NOON + at), did(1, 2));
        command.targets.push(cost("t", Ok(5)));
        change(&mut command, &mut records);
        write(&mut store, &command, &records, &[]);
    }
    let reader = Reader::open(&dir.path().join("store.sqlite"), MIGRATIONS).expect("reader");
    let same = |at_ms, records: &Records| {
        let of = command("now", at_ms);
        crate::commands::same_work(&reader, &of, &records.proofs).expect("read")
    };
    let found = same(NOON + 20, &now);
    let ids: Vec<_> = found.iter().map(|command| command.id.as_str()).collect();
    assert_eq!(ids, ["second", "first"]);
    assert_eq!(found[0].targets.len(), 1, "each is whole");
    assert_eq!(same(NOON + 1, &now).len(), 1, "only earlier ones");

    let mut always = did(1, 2);
    always.proofs[1].work = None;
    assert!(same(NOON + 20, &always).is_empty(), "nobody knows its work");
    let mut reused = did(1, 2);
    reused.proofs.remove(0);
    assert!(same(NOON + 20, &reused).is_empty(), "nothing ran");
}
