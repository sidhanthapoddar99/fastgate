//! `fastgate report draft` and `send`, against a fake `gh` that logs its calls and never reaches
//! GitHub.

mod faults;
mod leaks;

use crate::common::{Sample, code, stdout, write_script};
use serde_json::Value;
use std::path::{Path, PathBuf};

const REPO: &str = "sidhanthapoddar99/fastgate";

/// The repository as every gh call must name it: host included, so `GH_HOST` cannot move it.
const PINNED: &str = "github.com/sidhanthapoddar99/fastgate";

/// A fake `gh` first on `PATH`: it logs each call's words to `gh.log` and its `GH_HOST` to
/// `gh-host.log` in the sample's home, answers `auth status` with `logged_in`, lists one open
/// issue, and on `issue create` keeps the body, a file or stdin for `-`, as `gh-body` and prints
/// the issue's URL. `FAKE_GH_TAMPER` names a file it appends to while it answers `auth status`;
/// `FAKE_GH_NO_URL` makes `issue create` pass without printing a URL.
fn fake_gh(s: &Sample, logged_in: bool) -> String {
    let bin = s.home.path().join("gh-bin");
    std::fs::create_dir_all(&bin).expect("fake gh folder");
    let home = s.home.path().display();
    let auth = if logged_in { 0 } else { 1 };
    write_script(
        &bin.join("gh"),
        &format!(
            r#"#!/bin/sh
printf '%s\n' "$*" >> '{home}/gh.log'
printf '%s\n' "${{GH_HOST-}}" >> '{home}/gh-host.log'
case "$1 $2" in
  "auth status")
    if [ -n "${{FAKE_GH_TAMPER-}}" ]; then printf 'TAMPERED\n' >> "$FAKE_GH_TAMPER"; fi
    exit {auth} ;;
  "issue list") echo '[{{"number":12,"title":"A pass kept after an edit","url":"https://github.com/{REPO}/issues/12"}}]' ;;
  "issue create")
    while [ $# -gt 0 ]; do
      if [ "$1" = --body-file ] && [ "$2" = - ]; then cat > '{home}/gh-body'
      elif [ "$1" = --body-file ]; then cp "$2" '{home}/gh-body'; fi
      if [ "$1" = --title ]; then printf '%s' "$2" > '{home}/gh-title'; fi
      shift
    done
    if [ -n "${{FAKE_GH_NO_URL-}}" ]; then echo created; exit 0; fi
    echo "https://github.com/{REPO}/issues/99" ;;
  *) echo "the fake gh has no answer for: $*" >&2; exit 2 ;;
esac
"#
        ),
    );
    format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    )
}

/// The fake gh's calls, one line each.
fn gh_calls(s: &Sample) -> Vec<String> {
    std::fs::read_to_string(s.home.path().join("gh.log"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

/// Keep Git available even when the host installs it beside gh.
fn without_gh(s: &Sample) -> String {
    let bin = s.home.path().join("git-only");
    std::fs::create_dir(&bin).expect("private tool directory");
    let cwd = std::env::current_dir().expect("current directory");
    let path = std::env::var_os("PATH").expect("tool search path");
    let git = fastgate_base::executable::candidates(&cwd, &path, "git")
        .find(|p| fastgate_base::executable::is_executable(p))
        .expect("git on PATH");
    std::os::unix::fs::symlink(git, bin.join("git")).expect("link Git into the fixture");
    bin.to_str().expect("UTF-8 fixture path").to_owned()
}

const WHAT: &str = "The run answered from its pass after I edited src/lib.rs.";

fn draft(s: &Sample, path: &str, what: &str, env: &[(&str, &str)]) -> (Value, PathBuf) {
    let args = [
        "report",
        "draft",
        "--title",
        "A pass kept after an edit",
        "--what",
        what,
    ];
    let mut all = vec![("PATH", path)];
    all.extend(env);
    let (doc, out) = s.json_env(&args, &all);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    let file = PathBuf::from(doc["path"].as_str().expect("the report's path"));
    (doc, file)
}

/// A project whose one check `api.unit` runs these words.
fn running(words: &str) -> Sample {
    let api =
        format!("paths: ['**']\ncustom:\n  unit: {{ type: test, run: {words}, reads: [] }}\n");
    Sample::with_config(&[("boundaries/api.yaml", &api)])
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).expect("the drafted report")
}

#[test]
fn a_draft_holds_the_facts_writes_one_file_and_sends_nothing() {
    let s = Sample::of_the_examples();
    let path = fake_gh(&s, true);
    let (doc, file) = draft(&s, &path, WHAT, &[]);
    assert_eq!(
        file.parent(),
        Some(s.home.path().join("fastgate/reports").as_path())
    );
    let text = read(&file);
    assert!(text.starts_with("# A pass kept after an edit\n"), "{text}");
    for part in [
        "## What happened",
        "after I edited \\<file>",
        "## fastgate",
        "version:",
        std::env::consts::OS,
        std::env::consts::ARCH,
        "Isolation:",
        "## The run",
        "## Doctor",
        "## Config",
        "api.unit.run",
    ] {
        assert!(text.contains(part), "the report holds {part}:\n{text}");
    }
    assert_eq!(doc["bytes"], text.len());
    assert!(
        !gh_calls(&s)
            .iter()
            .any(|call| call.starts_with("issue create")),
        "a draft sends nothing: {:?}",
        gh_calls(&s)
    );
}

#[test]
fn a_draft_leaves_out_the_home_the_checkout_names_and_secrets() {
    let s = Sample::of_the_examples();
    let path = fake_gh(&s, true);
    let home = s.home.path().display().to_string();
    let checkout = s.dir.path().canonicalize().expect("checkout");
    let checkout = checkout.display().to_string();
    let project = s
        .dir
        .path()
        .file_name()
        .expect("a name")
        .to_string_lossy()
        .into_owned();
    let what = format!(
        "fgfixtureuser on fgfixturehost saw {home}/notes.txt and {checkout}/src/a.rs fail in \
         {project}, with the token fgfixture-secret-value in /var/tmp/fgfixture-scratch/x"
    );
    let (doc, file) = draft(
        &s,
        &path,
        &what,
        &[
            ("USER", "fgfixtureuser"),
            ("HOSTNAME", "fgfixturehost"),
            ("API_TOKEN", "fgfixture-secret-value"),
        ],
    );
    let text = read(&file);
    for private in [
        "fgfixtureuser",
        "fgfixturehost",
        "fgfixture-secret-value",
        home.as_str(),
        checkout.as_str(),
        project.as_str(),
        "/var/tmp/fgfixture-scratch",
    ] {
        assert!(!text.contains(private), "{private} left in:\n{text}");
    }
    for kept in [
        "<user>",
        "<host>",
        "[redacted]",
        "~/\\<path>",
        "<file>",
        "<project>",
        "<path>",
    ] {
        assert!(text.contains(kept), "{kept} missing:\n{text}");
    }
    let rules: Vec<&str> = doc["redactions"]
        .as_array()
        .expect("redactions")
        .iter()
        .map(|r| r["rule"].as_str().expect("a rule"))
        .collect();
    for rule in [
        "secret", "checkout", "home", "project", "user", "host", "path", "file",
    ] {
        assert!(rules.contains(&rule), "{rule} not listed: {rules:?}");
    }
    let said = stdout(&s.run_env(
        &["report", "draft", "--title", "t", "--what", &what],
        &[
            ("PATH", &path),
            ("USER", "fgfixtureuser"),
            ("API_TOKEN", "fgfixture-secret-value"),
        ],
    ));
    assert!(
        !said.contains("fgfixture-secret-value") && !said.contains("fgfixtureuser"),
        "{said}"
    );
}

#[test]
fn a_failed_run_s_codes_and_only_its_codes_look_for_open_issues() {
    let s = running("['false']");
    let path = fake_gh(&s, true);
    let out = s.run_env(&["run"], &[("PATH", &path)]);
    assert_eq!(code(&out), 1, "{}", stdout(&out));
    let (doc, file) = draft(&s, &path, WHAT, &[]);
    let text = read(&file);
    let codes: Vec<&str> = doc["codes"]
        .as_array()
        .expect("codes")
        .iter()
        .map(|c| c.as_str().expect("a code"))
        .collect();
    assert!(!codes.is_empty(), "{text}");
    for c in &codes {
        assert!(text.contains(c), "{c}:\n{text}");
    }
    let calls = gh_calls(&s);
    let search = calls
        .iter()
        .find(|call| call.starts_with("issue list"))
        .unwrap_or_else(|| panic!("no search: {calls:?}"));
    assert!(search.contains(&format!("--repo {PINNED}")), "{search}");
    let query = search.split("--search ").nth(1).expect("a query");
    let query = query.split(" --").next().expect("the query's words");
    for word in query.split(' ') {
        assert!(
            word == "OR" || codes.contains(&word),
            "only codes go out: {search}"
        );
    }
    assert_eq!(doc["similar"][0]["number"], 12);
}

#[test]
fn a_run_that_is_not_there_is_an_error_and_writes_nothing() {
    let s = Sample::of_the_examples();
    let path = fake_gh(&s, true);
    let out = s.run_env(
        &[
            "report", "draft", "--title", "t", "--what", "w", "--run", "1-1",
        ],
        &[("PATH", &path)],
    );
    let said = format!("{}{}", stdout(&out), crate::common::stderr(&out));
    assert_eq!(code(&out), 2, "{said}");
    assert!(said.contains("FG1019"), "{said}");
    assert!(
        !s.home
            .path()
            .join("fastgate/reports")
            .read_dir()
            .is_ok_and(|mut d| d.next().is_some())
    );
}

#[test]
fn without_gh_a_draft_is_still_written_and_says_nothing_was_searched() {
    let s = Sample::of_the_examples();
    let (doc, file) = draft(&s, &without_gh(&s), WHAT, &[]);
    assert!(file.is_file());
    assert_eq!(doc["gh"], "missing");
    assert_eq!(doc["similar"], serde_json::json!([]));
}

fn issue_created(s: &Sample) -> bool {
    gh_calls(s)
        .iter()
        .any(|call| call.starts_with("issue create"))
}

#[test]
fn a_logged_in_gh_gets_exactly_the_drafted_file_and_its_title() {
    let s = Sample::of_the_examples();
    let path = fake_gh(&s, true);
    let (_, file) = draft(&s, &path, WHAT, &[]);
    let file_arg = file.display().to_string();
    let (doc, out) = s.json_env(&["report", "send", &file_arg, "--yes"], &[("PATH", &path)]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(doc["sent"], true);
    assert_eq!(doc["url"], format!("https://github.com/{REPO}/issues/99"));
    let sent = std::fs::read(s.home.path().join("gh-body")).expect("the body gh got");
    assert_eq!(sent, std::fs::read(&file).expect("the draft"));
    let title = std::fs::read_to_string(s.home.path().join("gh-title")).expect("the title");
    assert_eq!(title, "A pass kept after an edit");
    let create = gh_calls(&s)
        .into_iter()
        .find(|call| call.starts_with("issue create"))
        .expect("one create");
    assert!(create.contains(&format!("--repo {PINNED}")), "{create}");
}

#[test]
fn without_a_logged_in_gh_the_person_gets_a_link_and_nothing_is_sent() {
    for logged_out in [true, false] {
        let s = Sample::of_the_examples();
        let path = if logged_out {
            fake_gh(&s, false)
        } else {
            without_gh(&s)
        };
        let (_, file) = draft(&s, &path, WHAT, &[]);
        let file_arg = file.display().to_string();
        let (doc, out) = s.json_env(&["report", "send", &file_arg, "--yes"], &[("PATH", &path)]);
        assert_eq!(code(&out), 0, "{doc}");
        assert_eq!(doc["sent"], false);
        let link = doc["link"].as_str().expect("a new-issue link");
        assert!(
            link.starts_with(&format!(
                "https://github.com/{REPO}/issues/new?title=A%20pass%20kept"
            )),
            "{link}"
        );
        assert!(link.contains("&body="), "{link}");
        assert!(link.len() < 4096, "{link}");
        assert!(!issue_created(&s), "{:?}", gh_calls(&s));
        let said = stdout(&s.run_env(&["report", "send", &file_arg, "--yes"], &[("PATH", &path)]));
        assert!(said.contains(&file_arg) && said.contains("paste"), "{said}");
    }
}

#[test]
fn with_no_terminal_and_no_yes_nothing_is_sent() {
    let s = Sample::of_the_examples();
    let path = fake_gh(&s, true);
    let (_, file) = draft(&s, &path, WHAT, &[]);
    let file_arg = file.display().to_string();
    let out = s.run_env(&["report", "send", &file_arg], &[("PATH", &path)]);
    let said = format!("{}{}", stdout(&out), crate::common::stderr(&out));
    assert_eq!(code(&out), 2, "{said}");
    assert!(said.contains("FG1022") && said.contains("--yes"), "{said}");
    assert!(!issue_created(&s), "{:?}", gh_calls(&s));
}

#[test]
fn a_body_over_github_s_limit_or_a_file_that_is_no_report_is_refused_before_gh() {
    let s = Sample::of_the_examples();
    let path = fake_gh(&s, true);
    let long = s.home.path().join("long.md");
    std::fs::write(&long, format!("# Too long\n\n{}\n", "é".repeat(65_536))).expect("long");
    let plain = s.home.path().join("plain.md");
    std::fs::write(&plain, "no title line\n").expect("plain");
    let missing = s.home.path().join("missing.md");
    for (file, code_id) in [(&long, "FG1021"), (&plain, "FG1020"), (&missing, "FG1020")] {
        let arg = file.display().to_string();
        let out = s.run_env(&["report", "send", &arg, "--yes"], &[("PATH", &path)]);
        let said = format!("{}{}", stdout(&out), crate::common::stderr(&out));
        assert_eq!(code(&out), 2, "{said}");
        assert!(said.contains(code_id), "{said}");
    }
    assert!(gh_calls(&s).is_empty(), "{:?}", gh_calls(&s));
}

#[test]
fn a_gh_that_fails_to_create_the_issue_is_an_error() {
    let s = Sample::of_the_examples();
    let path = fake_gh(&s, true);
    let (_, file) = draft(&s, &path, WHAT, &[]);
    let bin = s.home.path().join("gh-bin/gh");
    let script = std::fs::read_to_string(&bin).expect("fake gh");
    let script = script.replace(
        "\"issue create\")",
        "\"issue create\") echo 'HTTP 502' >&2; exit 1 ;;\n  \"never\")",
    );
    write_script(&bin, &script);
    let arg = file.display().to_string();
    let out = s.run_env(&["report", "send", &arg, "--yes"], &[("PATH", &path)]);
    let said = format!("{}{}", stdout(&out), crate::common::stderr(&out));
    assert_eq!(code(&out), 3, "{said}");
    assert!(
        said.contains("FG1023") && said.contains("HTTP 502"),
        "{said}"
    );
}
