use super::*;
use crate::commands::analyze::{live, tests::run as kept_run};
use fastgate_analytics::commands::{Changed, Ended, Parts, Records, record_ended};
use fastgate_base::test_git::git;
use fastgate_tui::analysis::Says;
use fastgate_workspace::config::test_project;
use std::fs;
use std::time::Duration;

fn configure(root: &Path) {
    test_project::write(
        root,
        &[
            ("fastgate.yaml", "id: shop\n"),
            (
                "boundaries/all.yaml",
                "paths: ['**']\ncustom:\n  t: { type: test, run: ['true'], reads: [] }\n",
            ),
        ],
    );
}

#[test]
fn a_short_list_keeps_the_whole_project_as_its_denominator() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q"]);
    configure(root);
    fs::write(root.join("cart.py"), "a = 1\nb = 2\nc = 3\n").unwrap();
    fs::write(root.join("sale.py"), "d = 4\n").unwrap();
    fs::write(root.join("test_cart.py"), "def test_cart(): pass\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "add files"]);
    let m = command()
        .try_get_matches_from(["code", "--top", "1"])
        .unwrap();
    let mut options = LoadOptions::files_only(Find::Upward(root.to_owned()));
    options.home = Some(root.join("home"));
    let told = from_options(&m, options).unwrap();
    assert_eq!(told.period.1 - told.period.0, 30 * 86_400_000_i64);
    let reply = answer(&told, args::top(&m));
    let (text, json, _) = reply.parts();
    assert!(text.contains("Code of shop") && text.contains("1 commit"));
    assert!(text.contains("Fewer than 10 commits") && text.contains("--since 90d"));
    assert!(text.contains("cart.py") && !text.contains("sale.py"));
    assert!(text.contains("75.0%") && text.contains("50.0%"), "{text}");
    assert_eq!(json["code"]["grew"], 4);
    assert_eq!(json["tests"]["last_week"], 1);
    assert_eq!(json["places"].as_array().unwrap().len(), 1);
    assert_eq!(json["places"][0]["grew"], 3);
    assert!(text.contains("an edit waits") && text.contains("unknown"));
    assert!(json["places"][0]["wait_ms"].is_null());
    assert_eq!(json["line_share"], 0.75);
    assert_eq!(json["change_share"], 0.5);
}

fn keep_edits(home: &Path) {
    let mut store = fastgate_analytics::Store::open(&fastgate_store::Home::fixture(home)).unwrap();
    let started = i64::try_from(now_ms()).unwrap() - 10_000;
    for n in 1..=6 {
        let mut run = kept_run("shop");
        run.id = format!("1-{n}");
        run.started_ms = started + n;
        run.whole = Duration::from_secs(1 + n as u64);
        run.parts = Ok(Parts {
            waited: Duration::from_secs(1),
            tested: Duration::from_secs(n as u64),
            ..Parts::default()
        });
        let mut names = vec!["apps/shop/api/cart.py".into()];
        if n == 1 {
            names.push("outside.py".into());
        }
        let records = Records {
            changed: Some(Changed {
                count: names.len() as u32,
                names,
            }),
            ..Records::default()
        };
        let ended = Ended {
            command: Some(&run),
            records: Some(&records),
            ..Ended::default()
        };
        record_ended(&mut store, ended).unwrap();
    }
}

#[test]
fn a_nested_project_matches_checkout_paths_and_ignores_edits_outside_it() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("apps/shop");
    git(dir.path(), &["init", "-q"]);
    configure(&root);
    fs::create_dir(root.join("api")).unwrap();
    fs::write(root.join("api/pyproject.toml"), "").unwrap();
    fs::write(root.join("api/cart.py"), "a = 1\n").unwrap();
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-qm", "add a package"]);
    let home = dir.path().join("home");
    keep_edits(&home);
    let mut options = LoadOptions::files_only(Find::Upward(root.join("api")));
    options.home = Some(home);
    let m = command().try_get_matches_from(["code"]).unwrap();
    let told = from_options(&m, options).unwrap();
    assert_eq!(told.waits.get("api"), Some(&4000));
    let reply = answer(&told, 10);
    let (text, json, _) = reply.parts();
    assert_eq!(json["places"][0]["wait_ms"], 4000);
    assert!(text.contains("4.0s  api/cart.py"), "{text}");
}

#[test]
fn the_live_view_and_command_read_the_same_checkout_and_whole_day() {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q"]);
    configure(dir.path());
    let words = ["code", "--since", "2025-01-02", "--until", "2025-01-02"].map(String::from);
    let m = command().try_get_matches_from(&words).unwrap();
    let printed = read_in(&m, dir.path()).unwrap();
    let live = live::code_in(&words, dir.path()).unwrap();
    let Says::Code {
        period,
        code,
        waits,
    } = live.says
    else {
        panic!("the wrong page");
    };
    assert_eq!(period, printed.period);
    assert_eq!(code, printed.code);
    assert_eq!(waits, printed.waits);
    let text = answer(&printed, 10);
    assert!(text.parts().0.contains("0 commits"));
    assert!(!text.parts().0.contains("Start with"));
}

#[test]
fn the_report_names_gaps_and_shows_the_rarer_files_count() {
    let path = format!("{}cart.py", "long/path/".repeat(12));
    let pair = Pair {
        paths: [path, "api/sale.py".into()],
        changes: [40, 25],
        together: 21,
    };
    let told = Told {
        period: (0, 200_000),
        code: Code {
            commits: 40,
            history_since_ms: Some(60_000),
            unread: (0..300).map(|n| format!("src/gone{n}.py")).collect(),
            places: vec![Place {
                path: "src/gone0.py".into(),
                part: ".".into(),
                changes: 1,
                lines: 10,
                weeks: Vec::new(),
            }],
            pairs: vec![pair],
            ..Code::default()
        },
        waits: BTreeMap::new(),
        project: "shop".into(),
        configured: true,
    };
    let reply = answer(&told, 10);
    let (text, json, _) = reply.parts();
    assert!(text.contains(&format!(
        "Shallow clone. History starts at {}",
        moment(60_000)
    )));
    assert!(text.contains("src/gone2.py") && !text.contains("src/gone3.py"));
    assert!(text.contains("and 297 more, see --json"));
    assert_eq!(json["unread"].as_array().unwrap().len(), 300);
    assert!(json["places"][0]["grew"].is_null());
    assert_eq!(text.matches("unknown").count(), 2);
    assert!(text.contains("21 of 25 times") && text.contains("cart.py  and  api/sale.py"));
    assert!(
        text.lines().all(|line| line.chars().count() <= 100),
        "{text}"
    );
}

#[test]
fn without_config_even_a_subfolder_reports_the_whole_checkout_without_waits() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let web = root.join("web");
    git(root, &["init", "-q"]);
    fs::create_dir(&web).unwrap();
    fs::write(root.join("sum.go"), "package sum\n").unwrap();
    fs::write(web.join("cart.js"), "export const n = 1\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "add both parts"]);
    let now = i64::try_from(now_ms()).unwrap();
    let start = fastgate_analytics::local_time::minute(now - 86_400_000).unwrap();
    let today = fastgate_analytics::local_time::minute(now).unwrap();
    let m = command()
        .try_get_matches_from(["code", "--since", &start[..10], "--until", &today[..10]])
        .unwrap();
    let full = read_in(&m, root).unwrap();
    let nested = read_in(&m, &web).unwrap();
    assert_eq!(full.code.places.len(), 2);
    assert_eq!(nested.code.places, full.code.places);
    let report = answer(&nested, 10);
    let (text, json, _) = report.parts();
    assert_eq!(json["project"], root.file_name().unwrap().to_str().unwrap());
    assert!(text.contains("fastgate init") && text.contains("recorded fastgate runs"));
    assert_eq!(text.matches("unknown").count(), 2);
    for place in json["places"].as_array().unwrap() {
        assert!(place["wait_ms"].is_null());
    }
    configure(root);
    let mut options = LoadOptions::files_only(Find::Upward(web));
    options.home = Some(root.join("home"));
    let configured = from_options(&m, options).unwrap();
    assert_eq!(configured.code.places, full.code.places);
    assert!(!answer(&configured, 10).parts().0.contains("fastgate init"));
}

#[test]
fn no_checkout_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let m = command().try_get_matches_from(["code"]).unwrap();
    let err = read_in(&m, dir.path()).expect_err("no Git repository");
    assert_eq!(err.exit_code(), 2);
    assert_eq!(err.0[0].code.id, "FG3001");
    git(dir.path(), &["init", "-q"]);
    let named = Find::File(dir.path().join(".fastgate/fastgate.yaml"));
    let err = from_options(&m, LoadOptions::files_only(named)).expect_err("named but missing");
    assert_eq!(err.0[0].code.id, "FG2001");
    test_project::write(dir.path(), &[("fastgate.yaml", "id: [\n")]);
    let err = read_in(&m, dir.path()).expect_err("broken config");
    assert_eq!(err.exit_code(), 2);
    assert_ne!(err.0[0].code.id, "FG2001");
}

#[test]
fn the_command_accepts_no_run_filters_or_exports() {
    for flag in ["--from", "--project", "--command", "--target", "--result"] {
        assert!(command().try_get_matches_from(["code", flag, "x"]).is_err());
    }
    for flag in ["--all-projects", "--filtered", "--full"] {
        assert!(command().try_get_matches_from(["code", flag]).is_err());
    }
    let invalid = command().try_get_matches_from(["code", "--top", "0"]);
    assert!(invalid.is_err());
    for word in ["0.7.0", "2h", "99999999999999999999w"] {
        let error = Period::calendar(0, word, Some("3h")).unwrap_err();
        assert_eq!(error.exit_code(), 2);
    }
}
