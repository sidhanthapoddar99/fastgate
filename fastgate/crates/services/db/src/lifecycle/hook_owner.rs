//! The hook owner remains the copy's borrower even when another process recovers the lease.

use super::*;
use std::fs;

fn fixture(root: &Path) -> (RunFile, Lease) {
    let run = RunFile::fixture(root);
    fs::create_dir_all(&run.cases_dir).unwrap();
    let planned = copy::plan(&run.run, 2).unwrap();
    let lease = Lease::new(&planned, 0, Some("case"), By::Handout, std::process::id());
    (run, lease)
}

fn invoke(run: &RunFile, lease: &mut Lease, phase: &str) -> fastgate_diag::Result<()> {
    let urls = urls(run, lease);
    let mut bound = bound_for(run, &urls, lease)?;
    bound
        .set
        .insert("FASTGATE_DB_WRAPPER_BIRTH".into(), "inherited".into());
    let script = r#"printf '%s|%s|%s' "$FASTGATE_DB_WRAPPER_PID" "$FASTGATE_DB_WRAPPER_BIRTH" "$FASTGATE_DB_SCHEMAS" > "$FASTGATE_DB_HOOK""#;
    let argv = ["sh", "-c", script].map(String::from);
    run_hook(run, &urls, &bound, lease, &argv, phase, None)
}

#[test]
fn both_hooks_see_the_same_borrower_and_exact_schemas() {
    let dir = tempfile::tempdir().unwrap();
    let (run, mut lease) = fixture(dir.path());
    let pid = std::process::id();
    let birth = crate::procs::start_time(pid).unwrap().unwrap();
    let expected = format!("{pid}|{birth}|{}", lease.schemas.join(" "));
    for phase in ["after-copy", "before-drop"] {
        invoke(&run, &mut lease, phase).expect("hook");
        assert_eq!(
            fs::read_to_string(dir.path().join(phase)).unwrap(),
            expected
        );
    }
}

#[test]
fn unknown_or_changed_birth_blocks_adoption_but_keeps_cleanup_possible() {
    let dir = tempfile::tempdir().unwrap();
    let (run, mut lease) = fixture(dir.path());
    for birth in [None, Some("99999999999999".to_owned())] {
        lease.owner_birth = birth;
        let error = invoke(&run, &mut lease, "after-copy").unwrap_err();
        assert_eq!(error.code.id, code::HOOK_FAILED.id);
        assert!(!dir.path().join("after-copy").exists());
        invoke(&run, &mut lease, "before-drop").expect("recovery");
        let owner = fs::read_to_string(dir.path().join("before-drop")).unwrap();
        let expected = lease.owner_birth.as_deref().unwrap_or_default();
        assert_eq!(owner.split('|').nth(1), Some(expected));
    }
}

fn socket_worker<const N: usize>(
    run: &mut RunFile,
) -> std::thread::JoinHandle<[serde_json::Value; N]> {
    use crate::control::message::{receive, send};
    use std::io::BufReader;
    use std::os::unix::net::UnixListener;

    let path = run.project_root.join("hook.sock");
    let listener = UnixListener::bind(&path).unwrap();
    run.hook_socket = Some(crate::hook_worker::Worker::ready(&path, std::process::id()).unwrap());
    std::thread::spawn(move || {
        let _probe = listener.accept().unwrap();
        std::array::from_fn(|_| {
            let (mut stream, _) = listener.accept().unwrap();
            let request = receive(&mut BufReader::new(&stream)).unwrap().unwrap();
            send(&mut stream, &serde_json::json!({"ok": true})).unwrap();
            request
        })
    })
}

#[test]
fn the_socket_worker_gets_the_recorded_identity_in_the_hook_environment() {
    let dir = tempfile::tempdir().unwrap();
    let (mut run, mut lease) = fixture(dir.path());
    let worker = socket_worker::<1>(&mut run);
    invoke(&run, &mut lease, "after-copy").expect("socket hook");
    let [request] = worker.join().unwrap();
    assert_eq!(request["owner_pid"], lease.owner_pid);
    assert_eq!(request["schemas"], serde_json::json!(lease.schemas));
    assert_eq!(
        request["environment"]["FASTGATE_DB_WRAPPER_BIRTH"],
        lease.owner_birth.unwrap()
    );
}

#[test]
fn schema_setup_uses_each_own_url_and_expands_only_when_requested() {
    use crate::spec::{Expansion, Hook};
    let dir = tempfile::tempdir().unwrap();
    let (mut run, mut lease) = fixture(dir.path());
    run.env.insert("APP_URL".into(), "{url}".into());
    let urls = urls(&run, &lease);
    let bound = bound_for(&run, &urls, &lease).unwrap();
    let script = r#"test "$APP_URL" = "$FASTGATE_DB_URL" && test "$APP_URL" = "$DATABASE_URL" && test "$1" = "$FASTGATE_DB_NAME/$FASTGATE_DB_WRAPPER_PID-$FASTGATE_DB_WRAPPER_BIRTH" && printf '%s' "$APP_URL" > "$2""#;
    let hook = Hook {
        expand: Expansion::Schema,
        command: [
            "sh",
            "-ec",
            script,
            "hook",
            "{database}/{owner-pid}-{owner-birth}",
            "{schema}",
        ]
        .map(String::from)
        .to_vec(),
        cases: vec![],
    };
    setup::invoke(
        &run,
        &urls,
        &bound,
        &mut lease,
        &hook,
        "before-rename",
        None,
    )
    .unwrap();
    for (i, name) in urls.schemas.iter().enumerate() {
        let actual = fs::read_to_string(dir.path().join(name)).unwrap();
        assert_eq!(actual, urls.schema_url(i).unwrap());
    }
    assert_eq!(bound.set["APP_URL"], urls.schema_url(0).unwrap());
}

fn expanded(
    run: &RunFile,
    lease: &mut Lease,
    hook: &crate::Hook,
    phase: &str,
) -> fastgate_diag::Result<()> {
    let urls = urls(run, lease);
    let bound = bound_for(run, &urls, lease)?;
    setup::invoke(run, &urls, &bound, lease, hook, phase, None)
}

#[test]
fn expanded_cleanup_accepts_a_legacy_lease_without_birth() {
    use crate::spec::Expansion;
    let dir = tempfile::tempdir().unwrap();
    let (run, mut lease) = fixture(dir.path());
    lease.owner_birth = None;
    for expand in [Expansion::Copy, Expansion::Schema] {
        let hook = crate::Hook {
            expand,
            command: [
                "sh",
                "-ec",
                r#"test -z "$1" && test -z "$FASTGATE_DB_WRAPPER_BIRTH" && echo "$2" >> cleaned"#,
                "hook",
                "{owner-birth}",
                "{schema}",
            ]
            .map(String::from)
            .to_vec(),
            cases: vec![],
        };
        assert!(expanded(&run, &mut lease, &hook, "after-copy").is_err());
        expanded(&run, &mut lease, &hook, "before-drop").expect("recover old lease");
    }
    let cleaned = fs::read_to_string(dir.path().join("cleaned")).unwrap();
    let [a, b] = &lease.schemas[..] else { panic!() };
    assert_eq!(cleaned, format!("{a}\n{a}\n{b}\n"));
}

#[test]
fn expanded_socket_schemas_match_each_url_and_argument() {
    let dir = tempfile::tempdir().unwrap();
    let (mut run, mut lease) = fixture(dir.path());
    let worker = socket_worker::<2>(&mut run);
    let hook = crate::Hook {
        expand: crate::spec::Expansion::Schema,
        command: vec!["worker".into(), "{schema}".into()],
        cases: vec![],
    };
    expanded(&run, &mut lease, &hook, "before-rename").unwrap();
    let urls = urls(&run, &lease);
    for (i, request) in worker.join().unwrap().iter().enumerate() {
        assert_eq!(request["arguments"][1], lease.schemas[i]);
        assert_eq!(request["environment"]["DATABASE_URL"], request["urls"][0]);
        for j in 0..2 {
            let k = (j + i) % 2;
            assert_eq!(request["schemas"][j], lease.schemas[k]);
            assert_eq!(request["urls"][j], urls.schema_url(k).unwrap());
        }
    }
}

#[test]
fn expanded_hook_checks_tokens_and_unescapes_a_literal_open_brace() {
    let dir = tempfile::tempdir().unwrap();
    let (run, mut lease) = fixture(dir.path());
    let mut hook = crate::Hook {
        expand: crate::spec::Expansion::Copy,
        command: [
            "sh",
            "-c",
            r#"printf '%s' "$1" > argument"#,
            "hook",
            "{{schema} {{literal}} {schema}",
        ]
        .map(String::from)
        .to_vec(),
        cases: vec![],
    };
    expanded(&run, &mut lease, &hook, "after-copy").unwrap();
    assert_eq!(
        fs::read_to_string(dir.path().join("argument")).unwrap(),
        format!("{{schema}} {{literal}} {}", lease.schemas[0])
    );
    hook.command[4] = "{shema}".into();
    assert!(expanded(&run, &mut lease, &hook, "after-copy").is_err());
}
