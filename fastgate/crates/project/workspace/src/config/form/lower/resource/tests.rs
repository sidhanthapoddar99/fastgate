//! What a file in `resources/` and the entries of `resources` become.

use super::{Around, Files, Services, Uses, services};
use crate::config::de::{Sink, Sourced, read};
use crate::config::keys::resource::Share;
use crate::config::keys::service::Refresh;
use crate::config::tree::yaml_doc;
use fastgate_diag::Diagnostic;
use serde::de::DeserializeOwned;
use std::path::Path;

fn typed<T: DeserializeOwned>(text: &str) -> Sourced<T> {
    let node = yaml_doc::parse(text, Path::new("r.yaml")).expect("parses");
    let sink = Sink::default();
    let value = read(&node, "", &sink);
    assert!(sink.is_empty(), "{:#?}", sink.into_diagnostics());
    value.expect("reads")
}

const DATABASE: &str = "\
args: { seed: small }
env: { MODE: test }
services:
  server:
    request: { PORT: port }
    env: { URL: 'db://127.0.0.1:{PORT}' }
    run: [sh, db.sh, start, '{seed}']
    refresh:
      run: [[sh, db.sh, copy], [sh, db.sh, more]]
      several: true
      cleanup: [sh, db.sh, drop]
    cleanup: [sh, db.sh, remove]
    export: [URL]
    limit: 2m
    reuse: false
  watcher:
    depends-on: [server]
    run: [{ run: [watch], background: true }]
";

fn lowered(uses: &str) -> (Services, Vec<Diagnostic>) {
    let files: Files = [("database".to_owned(), typed(DATABASE))].into();
    let uses: Uses = typed(&format!("check: {uses}")).value;
    let wrap = ["mise".to_owned(), "--".to_owned()];
    let keep = [Sourced::default_value("HOME".to_owned())];
    let around = Around {
        wrap: &wrap,
        keep: &keep,
    };
    let mut faults = Vec::new();
    (services(&files, &uses, around, &mut faults), faults)
}

fn words(line: &crate::config::keys::resource::ResourceCommand) -> String {
    line.run.value.join(" ")
}

#[test]
fn a_service_gets_the_words_of_its_file_and_of_the_project() {
    let (made, faults) = lowered("[]");
    assert!(faults.is_empty(), "{faults:#?}");
    let server = &made.defs["database.server"].value;
    let own = &server.service;
    assert_eq!(words(&server.prepare[0]), "mise -- sh db.sh start {seed}");
    assert_eq!(words(&server.start.value[1]), "mise -- sh db.sh more");
    assert_eq!(words(&server.stop[0]), "mise -- sh db.sh drop");
    let end = server.release.as_ref().unwrap();
    assert_eq!(words(&end.value[0]), "mise -- sh db.sh remove");
    assert_eq!(
        (own.env["MODE"].value.as_str(), own.keep[0].as_str()),
        ("test", "HOME")
    );
    assert_eq!((own.several, own.limit_ms), (true, Some(120_000)));
    assert!(server.cache.is_some());

    // What fastgate watches ends with the run, so nothing of it is kept.
    let watcher = &made.defs["database.watcher"].value;
    assert!(watcher.release.is_none() && watcher.prepare[0].background.is_some());
    let own = &watcher.service;
    assert_eq!(own.depends_on[0].value, "database.server");
}

/// A pass counts the whole definition. A running service counts it without
/// the way a group shares it. Even field order matters in these two keys.
#[test]
fn a_pass_and_a_running_service_keep_their_definition_bytes() {
    let (made, faults) = lowered("[]");
    assert!(faults.is_empty(), "{faults:#?}");
    let watcher = &made.defs["database.watcher"].value;
    let counted = concat!(
        r#"{"inputs":[],"share":"run","prepare":[{"run":["mise","--","watch"],"#,
        r#""env":{},"background":true}],"start":[],"ready":[],"stop":[],"#,
        r#""service":{"name":"database.watcher","refresh":"run","request":{},"#,
        r#""env":{"MODE":"test"},"args":{"seed":"small"},"export":[],"several":false,"#,
        r#""depends_on":["database.server"],"keep":["HOME"]}}"#,
    );
    assert_eq!(serde_json::to_string(watcher).unwrap(), counted);
    let shared = counted.replace(r#""share":"run""#, r#""share":"per-worker""#);
    assert_eq!(watcher.made().unwrap(), shared);
}

#[test]
fn each_way_to_use_a_service_is_a_definition_of_the_same_service() {
    let (made, faults) = lowered(
        "[database, database.server: { refresh: each-test, at-once: 6 }, \
         database.server: { refresh: true }, database.server: { args: { seed: large } }]",
    );
    assert!(faults.is_empty(), "{faults:#?}");
    let names: Vec<_> = made.of["check"]
        .iter()
        .map(|name| name.value.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "database.server",
            "database.watcher",
            "database.server each-test at-once=6",
            "database.server refresh",
            "database.server (seed=large)",
        ]
    );
    let def = |at: usize| &made.defs[names[at]].value;
    let refresh = |at: usize| def(at).service.refresh;
    assert_eq!((def(0).share, refresh(0)), (Share::Run, Refresh::Run));
    assert_eq!(
        (def(2).share, refresh(2)),
        (Share::PerWorker, Refresh::EachTest)
    );
    assert_eq!(
        (def(3).share, refresh(3)),
        (Share::PerWorker, Refresh::Group)
    );
    assert_eq!(def(0).made(), def(2).made());
    assert_eq!(def(0).made(), def(3).made());
    assert_ne!(
        def(0).made(),
        def(4).made(),
        "other values make another service"
    );
}

#[test]
fn an_entry_that_names_nothing_is_told_at_its_place() {
    for (uses, why) in [
        ("[storage]", "there is no .fastgate/resources/storage.yaml"),
        (
            "[database.other]",
            "only `database.server`, `database.watcher`",
        ),
        (
            "[database.server: { args: { size: big } }]",
            "no `args` called `size`",
        ),
        (
            "[{ database.server: {}, database.watcher: {} }]",
            "a line of its own",
        ),
    ] {
        let (_, faults) = lowered(uses);
        assert_eq!(faults.len(), 1, "{uses}: {faults:#?}");
        assert!(faults[0].cause.contains(why), "{}", faults[0].cause);
        assert!(faults[0].location.is_some());
    }
}
