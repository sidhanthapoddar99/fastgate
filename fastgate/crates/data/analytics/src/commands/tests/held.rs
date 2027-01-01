//! The suggestions of a project, followed in the store by the looks after its commands.

use super::*;
use crate::insights::track::{
    self, Choice, Held, Named, SetBy, Status, Told, Tracked, WARNING, Warned,
};
use crate::insights::{Insight, UnitKind};
use crate::store::IGNORED_SCHEMA;
use std::collections::BTreeMap;

/// The number of steps the build before the holders had.
const BEFORE: usize = 19;

fn split(target: &str) -> Insight {
    Insight {
        code: "FG6918".into(),
        target: target.into(),
        kind: UnitKind::Test,
        subject: None,
        evidence: BTreeMap::new(),
        message: "Split it.".into(),
        next: Vec::new(),
        strength: 1,
    }
}

/// Keeps `command`, and a look of its version just after it that held these.
fn end(store: &mut Store, command: &Command, targets: &[&str]) {
    keep(store, command);
    let held: Vec<Insight> = targets.iter().map(|target| split(target)).collect();
    let refresh = track::Refresh {
        at_ms: u64::try_from(command.started_ms + 4_000).expect("after 1970"),
        by: ShownBy {
            command: command.id.clone(),
            fastgate: command.fastgate.clone(),
            short_id: None,
        },
        runs: 1,
    };
    let look = store.batch(|tx| track::observed(tx, &command.project, &held, &refresh));
    look.expect("a look");
}

fn followed(dir: &Path, project: &str) -> Vec<Tracked> {
    let reader = Reader::open(&dir.join("store.sqlite"), MIGRATIONS).expect("reader");
    let one = track::read(&reader, project).expect("one project");
    let all = track::read_all(&reader).expect("every project");
    let same = all.into_iter().find(|(name, _)| name == project);
    assert_eq!(same.map(|(_, list)| list).unwrap_or_default(), one);
    one
}

/// What a command shows of itself, as `short ID by version`.
fn shown(by: Option<&ShownBy>) -> Option<(Option<&str>, &str)> {
    by.map(|by| (by.short_id.as_deref(), by.fastgate.as_str()))
}

#[test]
fn a_suggestion_names_the_first_and_the_last_run_that_held_it() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    let version = |id: &str, at: i64, fastgate: &str| Command {
        fastgate: fastgate.into(),
        ..command(id, at)
    };
    let (a, b, c) = (
        version("a", NOON, "1.0.0"),
        version("b", NOON + 10_000, "1.0.0"),
        version("c", NOON + 20_000, "2.0.0"),
    );
    end(&mut store, &a, &["t"]);
    end(&mut store, &b, &["t", "u"]);
    end(&mut store, &c, &["u"]);
    keep(&mut store, &version("d", NOON + 30_000, "2.0.0"));
    let followed = followed(dir.path(), "p");
    let of = |target: &str| {
        let key = track::key(&split(target));
        let mut found = followed.iter().filter(|entry| entry.key == key);
        found.next().expect("followed").clone()
    };
    let ids = [&a, &b, &c].map(Command::made_short_id);
    let t = of("t");
    assert_eq!(shown(t.first.as_ref()), Some((Some(&*ids[0]), "1.0.0")));
    assert_eq!(shown(t.last.as_ref()), Some((Some(&*ids[1]), "1.0.0")));
    assert_eq!(
        (t.seen, t.missing),
        (2, 1),
        "one that nobody looked after counts nothing"
    );
    let u = of("u");
    assert_eq!(shown(u.first.as_ref()), Some((Some(&*ids[1]), "1.0.0")));
    assert_eq!(shown(u.last.as_ref()), Some((Some(&*ids[2]), "2.0.0")));
}

#[test]
fn the_version_of_a_run_the_store_dropped_stays_and_its_short_id_goes() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    end(&mut store, &command("a", NOON), &["t"]);
    let drop = |tx: &rusqlite::Transaction<'_>| tx.execute("DELETE FROM command_run", []);
    store.batch(drop).expect("dropped");
    let followed = followed(dir.path(), "p");
    assert_eq!(shown(followed[0].first.as_ref()), Some((None, "0")));
}

#[test]
fn what_a_person_set_stays_across_runs_with_the_version_that_set_it() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    let key = Named::Key("FG6918:test:p:");
    // A person may set a status before any run held a suggestion.
    let fixed = |at_ms| Choice {
        status: Status::Fixed,
        ignored: None,
        at_ms,
        fastgate: "3.0.0",
    };
    let set = track::set_in(&mut store, "p", key, fixed(1)).expect("set");
    let set = set.expect("a key may be new");
    let unknown = Named::Id("00000000");
    let none = track::set_in(&mut store, "p", unknown, fixed(1)).expect("asked");
    assert!(none.is_none());
    end(&mut store, &command("a", NOON), &[]);
    assert_eq!(
        followed(dir.path(), "p"),
        [],
        "older than the history it keeps"
    );
    let now = fixed(u64::try_from(NOON).expect("after 1970"));
    let set_now = track::set_in(&mut store, "p", key, now).expect("set");
    end(&mut store, &command("b", NOON + 10_000), &[]);
    end(&mut store, &command("c", NOON + 20_000), &["t"]);
    let followed = followed(dir.path(), "p");
    let kept = followed.iter().find(|entry| entry.key == set.key);
    assert_eq!(kept, set_now.as_ref());
    let by = kept.and_then(|entry| entry.set.as_ref());
    assert_eq!(by.and_then(|set| set.fastgate.as_deref()), Some("3.0.0"));
}

/// The step fills a time in only where exactly one command ended just after it.
#[test]
fn the_history_from_before_the_step_is_filled_in_where_one_run_fits() {
    let dir = tempfile::tempdir().expect("temp");
    let path = dir.path().join("store.sqlite");
    let mut before = Store::open_at(&path, &MIGRATIONS[..BEFORE]).expect("the build before");
    for (id, project, at, version) in [
        ("a", "p", NOON, "1.0.0"),
        ("b", "p", NOON + 60_000, "1.1.0"),
        // Two that end together, and one of another project.
        ("c", "p", NOON + 120_000, "1.2.0"),
        ("d", "p", NOON + 120_100, "1.2.0"),
        ("e", "q", NOON + 180_000, "1.2.0"),
        // One that runs over the time of `b` and ends long after it.
        ("f", "p", NOON + 59_000, "1.3.0"),
    ] {
        let whole = Duration::from_secs(if id == "f" { 600 } else { 4 });
        let command = Command {
            project: project.into(),
            fastgate: version.into(),
            whole,
            ..command(id, at)
        };
        keep(&mut before, &command);
    }
    let ended = |start: i64| start + 3_980;
    let rows = [
        (
            "FG6918:test:both:",
            ended(NOON),
            Some(ended(NOON + 60_000)),
            2,
        ),
        (
            "FG6918:test:two:",
            ended(NOON),
            Some(ended(NOON + 120_000)),
            2,
        ),
        (
            "FG6918:test:other:",
            ended(NOON + 180_000),
            Some(ended(NOON)),
            2,
        ),
        ("FG6918:test:person:", ended(NOON), None, 0),
    ];
    let fill = |tx: &rusqlite::Transaction<'_>| -> rusqlite::Result<()> {
        for (key, first, last, seen) in rows {
            tx.execute(
                "INSERT INTO suggestion (project, key, first_ms, last_seen_ms, seen, missing, status,
                   set_by, set_ms) VALUES ('p', ?1, ?2, ?3, ?4, 0, 'fixed', 'fastgate', ?2)",
                rusqlite::params![key, first, last, seen],
            )?;
        }
        Ok(())
    };
    before.batch(fill).expect("rows of the build before");
    drop(before);
    let reader = Reader::open(&path, MIGRATIONS).expect("reader");
    let old = track::read(&reader, "p").expect("a store no write of this build moved on");
    assert!(old.iter().all(|entry| entry.first.is_none()), "{old:?}");
    drop(reader);

    let mut store = open(dir.path());
    let followed = followed(dir.path(), "p");
    let of = |target: &str| {
        let key = format!("FG6918:test:{target}:");
        let entry = followed
            .iter()
            .find(|entry| entry.key == key)
            .expect("kept");
        let id = |by: &Option<ShownBy>| {
            by.as_ref()
                .map(|by| (by.command.clone(), by.fastgate.clone()))
        };
        let set = entry.set.as_ref().expect("set");
        assert_eq!(set.by, SetBy::Fastgate);
        (id(&entry.first), id(&entry.last), set.fastgate.clone())
    };
    let named = |id: &str, version: &str| Some((id.to_owned(), version.to_owned()));
    let first = named("a", "1.0.0");
    let set = Some("1.0.0".to_owned());
    assert_eq!(
        of("both"),
        (first.clone(), named("b", "1.1.0"), set.clone())
    );
    assert_eq!(of("two"), (first.clone(), None, set.clone()));
    assert_eq!(of("other"), (None, first, None));
    assert_eq!(of("person"), (None, None, set), "no run held it");

    // The build before still writes the store, and what it writes has no holder.
    let mut before = Store::open_at(&path, &MIGRATIONS[..BEFORE]).expect("opens it still");
    let replaced = "INSERT OR REPLACE INTO suggestion (project, key, first_ms, last_seen_ms, seen,
        missing, status) VALUES ('p', 'FG6918:test:both:', 1, 2, 2, 0, 'not-started')";
    before.batch(|tx| tx.execute(replaced, [])).expect("writes");
    let again = self::followed(dir.path(), "p");
    let both = again
        .iter()
        .find(|entry| entry.key == "FG6918:test:both:")
        .expect("kept");
    assert_eq!((&both.first, &both.last, &both.set), (&None, &None, &None));
    end(&mut store, &command("g", NOON + 300_000), &["t"]);
}

#[test]
fn a_store_from_before_the_history_follows_no_suggestion() {
    let dir = tempfile::tempdir().expect("temp");
    let path = dir.path().join("store.sqlite");
    drop(Store::open_at(&path, &MIGRATIONS[..16]).expect("an old build"));
    assert_eq!(followed(dir.path(), "p"), []);
}

#[test]
fn one_that_an_older_build_dropped_is_ignored() {
    let dir = tempfile::tempdir().expect("temp");
    let path = dir.path().join("store.sqlite");
    let steps = &MIGRATIONS[..IGNORED_SCHEMA as usize - 1];
    let mut before = Store::open_at(&path, steps).expect("the build before");
    let row = "INSERT INTO suggestion (project, key, first_ms, last_seen_ms, seen, missing, status,
        set_by, set_ms) VALUES ('p', 'FG6918:test:t:', 1, 2, 3, 0, 'dropped', 'person', 4)";
    before.batch(|tx| tx.execute(row, [])).expect("a row");
    drop(before);
    let reader = Reader::open(&path, steps).expect("reader");
    let unmoved = track::read(&reader, "p").expect("read");
    drop(reader);
    drop(open(dir.path()));
    let moved = followed(dir.path(), "p");
    assert_eq!(unmoved, moved);
    assert_eq!((moved[0].status, moved[0].seen), (Status::Ignored, 3));
}

/// Keeps a command that gave these warnings, each of a check or of none, and started `ran`.
fn warns(store: &mut Store, id: &str, at: i64, given: &[(&str, Option<&str>)], ran: &[&str]) {
    let held = given.iter().map(|(subject, check)| Held {
        key: track::key_of("FG2046", WARNING, check.unwrap_or(""), Some(subject)),
        told: Some(Told {
            check: check.map(str::to_owned),
            subject: (*subject).to_owned(),
            ..Told::default()
        }),
    });
    let warned = Warned {
        held: held.collect(),
        ran: ran.iter().map(|name| (*name).to_owned()).collect(),
        ..Warned::default()
    };
    let ended = Ended {
        command: Some(&command(id, at)),
        warned: Some(&warned),
        ..Ended::default()
    };
    record_ended(store, ended).expect("kept");
}

#[test]
fn a_run_misses_the_warning_of_a_check_only_when_it_started_that_check() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    let both = [("of the check", Some("api")), ("of the project", None)];
    warns(&mut store, "a", NOON, &both, &["api"]);
    let missing = |dir: &Path| {
        let mut all: Vec<_> = (followed(dir, "p").into_iter())
            .map(|one| (one.told.expect("told").subject, one.missing))
            .collect();
        all.sort();
        all
    };
    let of = |check, project| {
        let named = |subject: &str, missing: u32| (subject.to_owned(), missing);
        vec![
            named("of the check", check),
            named("of the project", project),
        ]
    };
    assert_eq!(missing(dir.path()), of(0, 0));
    warns(&mut store, "b", NOON + 10_000, &[], &["web"]);
    assert_eq!(missing(dir.path()), of(0, 1), "nobody started `api`");
    warns(&mut store, "c", NOON + 20_000, &[], &["api"]);
    assert_eq!(missing(dir.path()), of(1, 2));
}
