use super::*;

fn redactor() -> Redactor {
    Redactor {
        secrets: Secrets::default().with(["s3cr3t-value"]),
        checkouts: vec!["/work/home/ana/code/app".into()],
        homes: vec!["/work/home/ana".into()],
        projects: vec!["app".into()],
        hosts: vec!["ana-laptop.lan".into(), "ana-laptop".into()],
        users: vec!["ana".into()],
        general: None,
    }
}

fn rules(done: &[Redaction]) -> Vec<(&'static str, usize)> {
    done.iter().map(|r| (r.rule, r.count)).collect()
}

#[test]
fn the_checkout_goes_before_the_home_that_holds_it() {
    let (text, done) = redactor().apply(
        "/work/home/ana/code/app/src/lib.rs and /work/home/ana/notes, in /work/home/ana/code/app",
    );
    assert_eq!(text, "src/lib.rs and ~/<path>, in .");
    assert_eq!(rules(&done), [("checkout", 2), ("home", 1)]);
}

#[test]
fn a_folder_matches_only_whole_path_parts() {
    let (text, done) = redactor().apply("/work/home/anabel/x /srv/work/home/ana/y");
    assert_eq!(text, "<path> <path>");
    assert_eq!(rules(&done), [("path", 2)]);
}

#[test]
fn other_absolute_paths_go_but_the_system_s_own_stay() {
    let (text, done) = redactor().apply(
        "ran /usr/bin/cc and /etc/os-release, wrote /var/tmp/x/y and /dev/shm/z, saw C:\\Users\\q\\f \
         and https://github.com/o/r",
    );
    assert_eq!(
        text,
        "ran /usr/bin/cc and /etc/os-release, wrote <path> and <path>, saw <path> \
         and https://github.com/o/r"
    );
    assert_eq!(rules(&done), [("path", 3)]);
}

#[test]
fn names_go_only_as_whole_words_and_hosts_in_any_case() {
    let (text, done) = redactor().apply("ana on ANA-LAPTOP.lan built app; banana and apple stay");
    assert_eq!(
        text,
        "<user> on <host> built <project>; banana and apple stay"
    );
    assert_eq!(rules(&done), [("project", 1), ("host", 1), ("user", 1)]);
}

#[test]
fn secrets_and_url_passwords_are_masked_first() {
    let (text, done) = redactor().apply("token s3cr3t-value at postgres://u:pw1234@db/x");
    assert!(
        !text.contains("s3cr3t-value") && !text.contains("pw1234"),
        "{text}"
    );
    assert_eq!(
        done[0],
        Redaction {
            rule: "secret",
            count: 2
        }
    );
}

#[test]
fn a_one_letter_name_or_root_folder_is_never_a_rule() {
    let r = Redactor {
        users: vec!["a".into()],
        homes: vec!["/".into()],
        ..Redactor::default()
    };
    let (text, done) = r.apply("a b c");
    assert_eq!(text, "a b c");
    assert!(done.is_empty());
}

#[test]
fn a_shorter_secret_never_leaves_the_rest_of_a_longer_one() {
    let r = Redactor {
        secrets: Secrets::default().with(["prod", "prod_live_sk_9f8e7d6c"]),
        ..Redactor::default()
    };
    let (text, _) = r.apply("key prod_live_sk_9f8e7d6c and prod");
    assert_eq!(text, "key [redacted] and [redacted]");
}

#[test]
fn a_path_under_the_home_keeps_only_the_home_mark() {
    let (text, done) = redactor().apply("saw /work/home/ana/clients/acme corp/x.txt, then ~");
    assert_eq!(text, "saw ~/<path>, then ~");
    assert_eq!(rules(&done), [("home", 1)]);
}

#[test]
fn windows_paths_in_every_spelling_go() {
    let r = Redactor {
        checkouts: vec!["C:\\Users\\ana\\app".into()],
        ..Redactor::default()
    };
    let (text, _) =
        r.apply("C:\\Users\\ana\\app\\src\\a.rs C:/Users/q/f \\\\server\\share\\x \\\\?\\C:\\y");
    assert_eq!(text, "src\\a.rs <path> <path> <path>");
    let (json, _) = r.apply("\"C:\\\\Users\\\\ana\\\\app\\\\src\"");
    assert_eq!(json, "\"src\"");
}

#[test]
fn a_path_with_spaces_a_file_url_and_opt_go_whole() {
    let (text, _) = Redactor::default().apply(
        "at /var/tmp/Acme Corp/secret.db and more, file:///var/tmp/acme/s and /opt/acme-corp/run",
    );
    assert_eq!(text, "at <path> and more, file://<path> and <path>");
}

#[test]
fn a_name_goes_inside_a_compound_name_too() {
    let (text, _) = redactor().apply("app-api, app_core and ana-dev; banana and apple stay");
    assert_eq!(
        text,
        "<project>-api, <project>_core and <user>-dev; banana and apple stay"
    );
}

#[test]
fn a_project_s_names_are_its_folder_and_its_id_but_never_fastgate_s_own() {
    let acme = project_names(
        Some(Path::new("/w/acme-api")),
        Some("acme-api-1a2b3c4d5e6f"),
    );
    assert_eq!(acme, ["acme-api", "acme-api", "acme-api-1a2b3c4d5e6f"]);
    let own = project_names(
        Some(Path::new("/w/fastgate")),
        Some("fastgate-1a2b3c4d5e6f"),
    );
    assert_eq!(own, ["fastgate-1a2b3c4d5e6f"]);
    let (text, _) = Redactor {
        projects: own,
        ..Redactor::default()
    }
    .apply("fastgate run in fastgate-1a2b3c4d5e6f");
    assert_eq!(text, "fastgate run in <project>");
}

#[test]
fn a_long_word_with_no_space_is_read_once() {
    let hex = "0f".repeat(100_000);
    let text = format!("\"blob\":\"{hex}\" at /work/home/ana/x\n");
    let clock = std::time::Instant::now();
    let (out, count) = paths::paths(&text);
    assert!(
        clock.elapsed() < std::time::Duration::from_secs(2),
        "{:?}",
        clock.elapsed()
    );
    assert_eq!(count, 1);
    assert!(out.ends_with(" at <path>\n") && out.contains(&hex));
}

#[test]
fn a_path_after_an_escaped_newline_is_taken_out_as_after_a_real_one() {
    for (json, scrubbed) in [
        (
            r#""at x.rs:1\n/work/home/ana/notes/a.md""#,
            r#""at x.rs:1\n~/<path>""#,
        ),
        (r#""at x.rs:1\t/srv/acme/b.txt""#, r#""at x.rs:1\t<path>""#),
        (
            r#""at x.rs:1\r/work/home/ana/code/app/src/c.rs""#,
            r#""at x.rs:1\rsrc/c.rs""#,
        ),
    ] {
        assert_eq!(redactor().apply(json).0, scrubbed);
    }
}

#[test]
fn a_credential_no_rule_knows_by_value_goes_by_its_context() {
    let text = "Authorization: Bearer TEST_ONLY_ALPHA\n\
                ran deploy --token TEST_ONLY_BETA --jobs 8\n\
                got https://example.invalid/r?page=2&access_token=TEST_ONLY_GAMMA&x=1\n\
                cloned https://TEST_ONLY_DELTA@example.invalid/o/r\n\
                env API_PASSWORD=TEST_ONLY_EPSILON and {\"client_secret\": \"TEST_ONLY_ZETA\"}\n\
                escaped {\\\"api_key\\\":\\\"TEST_ONLY_ETA\\\"}\n";
    let (out, done) = Redactor::default().apply(text);
    for planted in [
        "ALPHA", "BETA", "GAMMA", "DELTA", "EPSILON", "ZETA", "ETA\\",
    ] {
        assert!(
            !out.contains(&format!("TEST_ONLY_{planted}")),
            "{planted}:\n{out}"
        );
    }
    assert!(rules(&done).contains(&("credential", 7)), "{done:?}\n{out}");
    // What the rule keeps: the names, an ordinary value of a wider name, and plain numbers.
    for kept in [
        "Authorization: ",
        "--jobs 8",
        "page=2",
        "&x=1",
        "example.invalid/o/r",
    ] {
        assert!(out.contains(kept), "{kept}:\n{out}");
    }
}

#[test]
fn an_ordinary_value_and_a_rust_path_are_not_credentials() {
    let text = "--private myrepo sort_key=name test config::secret::tests::x ok\n\
                primary_key: 5 sort_key=name\n";
    let (out, done) = Redactor::default().apply(text);
    assert_eq!(out, text);
    assert!(done.is_empty(), "{done:?}");
}

#[test]
fn a_project_s_name_goes_in_any_case_and_after_an_escaped_newline() {
    let r = Redactor {
        projects: vec!["OrchidShop".into()],
        ..Redactor::default()
    };
    let (out, _) = r.apply("orchidshop-1a2b ORCHIDSHOP failed\\nOrchidShop again");
    assert!(!out.to_lowercase().contains("orchidshop"), "{out}");
}

#[test]
fn a_path_glued_to_a_short_flag_goes() {
    let (out, done) =
        Redactor::default().apply("cc -I/srv/ClientTree/include -L/srv/ClientTree/lib");
    assert_eq!(out, "cc -I<path> -L<path>");
    assert_eq!(rules(&done), [("path", 2)]);
}

#[test]
fn a_long_line_of_separators_is_read_once() {
    let text = "=:".repeat(100_000) + &"\\n".repeat(50_000);
    let started = std::time::Instant::now();
    Redactor::default().apply(&text);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn a_long_word_of_wide_characters_before_a_space_is_no_flag() {
    let text = format!("{} --token TEST_ONLY_WIDE", "─".repeat(40));
    let (out, _) = Redactor::default().apply(&text);
    assert!(out.starts_with(&"─".repeat(40)), "{out}");
    assert!(!out.contains("TEST_ONLY_WIDE"), "{out}");
}

#[test]
fn a_label_with_space_before_its_colon_still_marks_its_value() {
    let text = "  \"client_secret\" : \"TEST_ONLY_SPACED\",\n  api_token = TEST_ONLY_EQUALS\n";
    let (out, _) = Redactor::default().apply(text);
    assert!(!out.contains("TEST_ONLY_SPACED"), "{out}");
    assert!(!out.contains("TEST_ONLY_EQUALS"), "{out}");
}

#[test]
fn a_view_s_aside_after_a_label_is_no_value_but_a_bracketed_secret_is() {
    for aside in [
        "(text, left out)",
        "(3 values, left out)",
        "(a table, left out)",
    ] {
        let text = format!("env.API_TOKEN = {aside}\n");
        let (out, _) = Redactor::default().apply(&text);
        assert_eq!(out, text);
    }
    for text in [
        "password=(TEST_ONLY_OLD) and more\n",
        // Brackets that close a line later, or hold other words, are no aside a view writes.
        "password=(TEST_ONLY_SPAN\nlater, left out)\n",
        "password=(TEST_ONLY_WORDS, left out)\n",
    ] {
        let (out, _) = Redactor::default().apply(text);
        assert!(!out.contains("TEST_ONLY_"), "{out}");
    }
}

#[test]
fn a_report_loses_the_project_s_files_and_keeps_other_words() {
    let of = |text: &str| general::files(text).0;
    assert_eq!(
        of("changed crates/a/src/lib.rs:12:4, ./web/app.tsx and tariffs.py."),
        "changed <file>, <file> and <file>."
    );
    for kept in [
        "lint and/or test, yes/no, 3/4 of 16 threads on 02/01/2027",
        "https://github.com/o/r/issues/1 and /usr/bin/cc",
        "Cargo.toml, Node.js and .fastgate/fastgate.yaml",
        "fastgate 0.11.0 on linux x86_64, kernel 7.3.0-23-generic",
    ] {
        assert_eq!(of(kept), kept);
    }
}

#[test]
fn a_sentence_loses_what_it_quotes_and_the_paths_of_tests() {
    assert_eq!(
        general::sentence("`cargo test -p acme` ended: acme::pay::refund failed"),
        "`<name>` ended: <name> failed"
    );
    for kept in [
        "`fastgate explain FG6010` and `--no-cache` say more",
        "the check `api.unit` waited 47 s",
    ] {
        assert_eq!(general::sentence(kept), kept);
    }
    // A sentence cut inside a quotation still loses the quoted part.
    assert_eq!(general::sentence("ran `cargo test -p ac"), "ran `<name>");
}

#[test]
fn telling_names_get_a_kind_and_a_number_and_common_ones_stay() {
    let report = serde_json::json!({
        "targets": [{"name": "acme.unit"}, {"name": "api.unit"}, {"name": "acme.unit-fast"}],
        "left_out": [{"target": "ledger.e2e"}],
    });
    let names = general::Names::of(None, Some(&report));
    let r = Redactor::default().general(names);
    let (text, done) = r.apply("api.unit, acme.unit, acme.unit-fast, Ledger.e2e.reuse");
    assert_eq!(text, "api.unit, check-1, check-2, check-3.reuse");
    assert_eq!(rules(&done), [("name", 3)]);
}
