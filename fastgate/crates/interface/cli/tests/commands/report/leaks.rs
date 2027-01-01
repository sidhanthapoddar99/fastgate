//! A report carries only what fastgate itself says. Each test plants a private value where the
//! machine, the tests or the config hold it, and shows that it never reaches the draft, the
//! issue or the link.

use super::{PINNED, WHAT, draft, fake_gh, gh_calls, read, running};
use crate::common::{Sample, busy, code, git, stdout};
use std::fs;

/// Another checkout on this machine, under the account's home, whose run holds a lease while the
/// draft is written, so doctor's disk listing would name its build folder.
#[test]
fn the_doctor_part_names_no_other_checkout_and_no_disk() {
    let s = Sample::of_the_examples();
    let path = fake_gh(&s, true);
    let other = s.home.path().join("clients/fgfixture-acme-client");
    fs::create_dir_all(other.join("target")).expect("another checkout");
    let unit = "paths: ['**']\ncustom:\n  \
                unit: { type: test, run: [sh, -c, touch started; sleep 600], reads: [] }\n";
    fastgate_workspace::config::test_project::write(&other, &[("boundaries/api.yaml", unit)]);
    git(&other, &["init", "-q", "-b", "main"]);
    git(&other, &["add", ".fastgate"]);
    git(
        &other,
        &[
            "-c",
            "user.name=f",
            "-c",
            "user.email=f@f",
            "commit",
            "-q",
            "-m",
            "x",
        ],
    );
    let at = other.display().to_string();
    let mut running = busy::piped(s.command().args(["run", "--dir", &at]).env("PATH", &path));
    busy::until_beside(&mut running, "the other run starts", || {
        other.join("started").exists()
    });
    let (_, file) = draft(&s, &path, WHAT, &[]);
    drop(running);
    let text = read(&file);
    assert!(!text.contains("fgfixture-acme-client"), "{text}");
    assert!(!text.contains("Disk space"), "{text}");
}

/// A test's own failure message holds what the test read; only fastgate's words go in.
#[test]
fn the_run_part_holds_no_test_output() {
    let s = Sample::with_config(&[(
        "boundaries/api.yaml",
        "paths: ['**']\ncustom:\n  \
         unit: { type: test, run: [sh, fail.sh], reads: [], report: junit }\n",
    )]);
    s.write(
        "fail.sh",
        "printf '%s' '<testsuite name=\"s\"><testcase name=\"c\"><failure message=\"fgfixture-leaked-output\">\
         fgfixture-leaked-output in detail</failure></testcase></testsuite>' > \"$FASTGATE_JUNIT\"\nexit 1\n",
    );
    git(s.dir.path(), &["add", ".fastgate", "fail.sh"]);
    let path = fake_gh(&s, true);
    let out = s.run_env(&["run"], &[("PATH", &path)]);
    assert_eq!(code(&out), 1, "{}", stdout(&out));
    let (doc, file) = draft(&s, &path, WHAT, &[]);
    let text = read(&file);
    assert!(!text.contains("fgfixture-leaked-output"), "{text}");
    for part in ["verdict: red", "FG6010", "1 failed"] {
        assert!(text.contains(part), "{part} missing:\n{text}");
    }
    assert!(!doc["codes"].as_array().expect("codes").is_empty(), "{doc}");
}

/// A stranger reads the issue: what the project calls its checks and files stays out, in the
/// person's own words too, and the numbers that show the fault stay in.
#[test]
fn a_draft_is_general_and_names_no_check_and_no_file_of_the_project() {
    let s = Sample::with_config(&[(
        "boundaries/fgfixture-billing.yaml",
        "paths: ['**']\ncustom:\n  \
         acme-import: { type: test, run: ['false'], reads: [] }\n",
    )]);
    let path = fake_gh(&s, true);
    let out = s.run_env(&["run"], &[("PATH", &path)]);
    assert_eq!(code(&out), 1, "{}", stdout(&out));
    let title = "fgfixture-billing.acme-import waits";
    let what = "fgfixture-billing.acme-import waited 47 s on 16 threads after an edit of \
                crates/acme-import/src/ledger.rs:12 and of tariffs.rs";
    let args = ["report", "draft", "--title", title, "--what", what];
    let (doc, out) = s.json_env(&args, &[("PATH", &path)]);
    assert_eq!(code(&out), 0, "{doc}");
    let file = doc["path"].as_str().expect("a path");
    let text = fs::read_to_string(file).expect("the draft");
    for private in ["billing", "acme", "ledger", "tariffs"] {
        assert!(!text.contains(private), "{private} left in:\n{text}");
        assert!(!file.contains(private), "{private} left in {file}");
    }
    for kept in [
        "# check-1 waits",
        "check-1 waited 47 s on 16 threads after an edit of \\<file> and of \\<file>",
        "check-1: failed",
        "check-1.type = \"test\"",
    ] {
        assert!(text.contains(kept), "{kept} missing:\n{text}");
    }
}

/// A value under any key but a few plain settings may be a credential, as in a command line.
#[test]
fn the_config_part_holds_no_value_that_could_be_a_credential() {
    let s = running("[curl, -H, 'Authorization: Bearer fgfixture-inline-token']");
    let path = fake_gh(&s, true);
    let (_, file) = draft(&s, &path, WHAT, &[]);
    let text = read(&file);
    assert!(!text.contains("fgfixture-inline-token"), "{text}");
    assert!(text.contains("api.unit.type = \"test\""), "{text}");
    assert!(
        text.contains("api.unit.run = (3 values, left out)"),
        "{text}"
    );
}

/// A config that does not load still names the checkout; its folder name never goes out.
#[test]
fn a_broken_config_still_hides_the_checkout_and_its_name() {
    let s = Sample::with_config(&[("fastgate.yaml", "checks: { limit: [\n")]);
    let path = fake_gh(&s, true);
    let name = s
        .dir
        .path()
        .file_name()
        .expect("a name")
        .to_string_lossy()
        .into_owned();
    let what = format!("the checkout {name} has a broken config");
    let (_, file) = draft(&s, &path, &what, &[]);
    let text = read(&file);
    assert!(!text.contains(name.as_str()), "{name} left in:\n{text}");
    assert!(text.contains("<project>"), "{text}");
}

/// The file name is local, but it is printed; it takes the redacted title.
#[test]
fn the_file_name_takes_the_redacted_title() {
    let s = Sample::of_the_examples();
    let path = fake_gh(&s, true);
    let args = [
        "report",
        "draft",
        "--title",
        "fgfixtureuser broke it",
        "--what",
        WHAT,
    ];
    let (doc, out) = s.json_env(&args, &[("PATH", &path), ("USER", "fgfixtureuser")]);
    assert_eq!(code(&out), 0, "{doc}");
    let file = doc["path"].as_str().expect("a path");
    assert!(!file.contains("fgfixtureuser"), "{file}");
}

/// What the person saw is what goes out, even when the file changes while they read it.
#[test]
fn send_sends_the_bytes_it_checked_even_if_the_file_changes_after() {
    let s = Sample::of_the_examples();
    let path = fake_gh(&s, true);
    let (_, file) = draft(&s, &path, WHAT, &[]);
    let read_before = fs::read(&file).expect("the draft");
    let arg = file.display().to_string();
    let env = [("PATH", path.as_str()), ("FAKE_GH_TAMPER", arg.as_str())];
    let (doc, out) = s.json_env(&["report", "send", &arg, "--yes"], &env);
    assert_eq!(code(&out), 0, "{doc}");
    let sent = fs::read(s.home.path().join("gh-body")).expect("the body gh got");
    assert_eq!(
        String::from_utf8_lossy(&sent),
        String::from_utf8_lossy(&read_before)
    );
}

/// `GH_HOST` never moves a report off github.com.
#[test]
fn every_gh_call_names_github_com() {
    let s = running("['false']");
    let path = fake_gh(&s, true);
    let host = [("PATH", path.as_str()), ("GH_HOST", "ghe.example.test")];
    s.run_env(&["run"], &host);
    let (_, file) = draft(&s, &path, WHAT, &[("GH_HOST", "ghe.example.test")]);
    let arg = file.display().to_string();
    let out = s.run_env(&["report", "send", &arg, "--yes"], &host);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    let hosts = fs::read_to_string(s.home.path().join("gh-host.log")).expect("hosts");
    assert!(hosts.lines().all(|h| h == "github.com"), "{hosts}");
    for call in gh_calls(&s).iter().filter(|c| c.starts_with("issue")) {
        assert!(call.contains(&format!("--repo {PINNED}")), "{call}");
    }
}

/// A link is kept in browser history: it carries the title and what happened, both capped.
#[test]
fn the_link_holds_only_the_title_and_what_happened_both_capped() {
    let s = Sample::with_config(&[(
        "boundaries/api.yaml",
        "paths: ['**']\ncustom:\n  \
         fgfixtureconfigcheck: { type: test, run: ['true'], reads: [] }\n",
    )]);
    let path = super::without_gh(&s);
    let title = "a".repeat(3_000);
    let args = ["report", "draft", "--title", &title, "--what", WHAT];
    let (doc, out) = s.json_env(&args, &[("PATH", &path)]);
    assert_eq!(code(&out), 0, "{doc}");
    let file = doc["path"].as_str().expect("a path").to_owned();
    let (doc, out) = s.json_env(&["report", "send", &file, "--yes"], &[("PATH", &path)]);
    assert_eq!(code(&out), 0, "{doc}");
    let link = doc["link"].as_str().expect("a link");
    assert!(link.len() <= 2_500, "{} bytes", link.len());
    assert!(!link.contains("fgfixtureconfigcheck"), "{link}");
    assert!(!link.contains("Isolation"), "{link}");
    assert!(link.contains("edited%20%5C%3Cfile%3E"), "{link}");
}

/// gh can pass and print no URL; the error says so instead of an empty cause.
#[test]
fn a_gh_that_passes_without_a_url_says_so() {
    let s = Sample::of_the_examples();
    let path = fake_gh(&s, true);
    let (_, file) = draft(&s, &path, WHAT, &[]);
    let arg = file.display().to_string();
    let out = s.run_env(
        &["report", "send", &arg, "--yes"],
        &[("PATH", &path), ("FAKE_GH_NO_URL", "1")],
    );
    let said = format!("{}{}", stdout(&out), crate::common::stderr(&out));
    assert_eq!(code(&out), 3, "{said}");
    assert!(
        said.contains("FG1023") && said.contains("no issue URL"),
        "{said}"
    );
}
