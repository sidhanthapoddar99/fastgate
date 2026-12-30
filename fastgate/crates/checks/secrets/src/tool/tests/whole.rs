//! The stand-in reports synthetic values at high confidence. Only locations leave the test.

use super::fixture::{Project, answer, hit};
use crate::{Level, Secrets, Sure, Verdict};
use serde_json::{Value, json};

fn encode(bytes: &[u8]) -> String {
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::new();
    for chunk in bytes.chunks(3) {
        let mut word = [0; 4];
        word[1..=chunk.len()].copy_from_slice(chunk);
        let number = u32::from_be_bytes(word);
        for i in 0..4 {
            let index = (number >> (18 - 6 * i)) & 63;
            text.push(if i > chunk.len() {
                '='
            } else {
                alphabet[index as usize] as char
            });
        }
    }
    text
}

fn block(kind: &str, body: &str) -> String {
    format!("-----BEGIN {kind}-----\n{body}\n-----END {kind}-----")
}

fn der() -> String {
    let payload = (0..94u8).map(|i| i.wrapping_mul(73));
    let mut bytes: Vec<_> = [0x30, 94].into_iter().chain(payload).collect();
    // Both a plus and a slash must occur in the encoded body.
    bytes[3..6].copy_from_slice(&[0xfb, 0xef, 0xff]);
    let body = encode(&bytes);
    format!("{}\n{}", &body[..64], &body[64..])
}

fn entry(path: &str, value: &str) -> Value {
    let mut found = hit(path, 1, "high", "a");
    found["match"]["value"] = json!(value);
    found["match"]["context"] = json!(value);
    found
}

fn check(project: &Project, rows: Vec<(&str, String, bool)>) {
    let hits = rows.iter().map(|(path, value, _)| entry(path, value));
    project.answer(answer(hits.collect()));
    let report = project.check(&Secrets::default());
    assert!(report.unknown.is_none());
    for (path, _, shown) in rows {
        let high = report.findings.iter().any(|f| f.path == path);
        let low = report.less_sure.iter().any(|f| {
            f.path == path && f.sure == Sure::Low && f.what.contains("no whole key in it")
        });
        assert_eq!((high, low), (shown, !shown), "{path}");
    }
}

#[test]
fn a_private_block_needs_a_complete_body() {
    let body = der();
    let pem = |body: &str| block("PRIVATE KEY", body);
    let whole = pem(&body);
    let mut long = [7; 260];
    long[..4].copy_from_slice(&[0x30, 0x82, 1, 0]);
    let cert = block("CERTIFICATE", &body);
    let encrypted = format!("Proc-Type: 4,ENCRYPTED\n{}", encode(&[0x30; 64]));
    let ssh = block("OPENSSH PRIVATE KEY", &encode(&[7; 48]));
    let pgp = format!("{}\n=abcd", encode(&[7; 48]));
    let code = format!(
        "{}\" + base64.StdEncoding.EncodeToString(x)",
        encode(&[7; 48])
    );
    check(
        &Project::new(),
        vec![
            ("der", whole.clone(), true),
            ("long", pem(&encode(&long)), true),
            ("chain", format!("{cert}\n{whole}"), true),
            ("escaped", whole.replace('\n', "\\n"), true),
            ("go", whole.replace('\n', "\\n\" +\n\""), true),
            ("js", whole.replace('\n', "\\n' +\n'"), true),
            ("bytes", whole.replace('\n', "\\n\"\nb\""), true),
            ("php", whole.replace('/', "\\/"), true),
            ("dotnet", whole.replace('+', "\\u002B"), true),
            ("comment", whole.replace('\n', "\n# "), true),
            ("slashes", whole.replace('\n', "\n// "), true),
            ("spaced", pem(&body.replace('\n', " ")), true),
            (
                "ignored",
                whole.replace('\n', "\\n\" + // scan:ignore\n\""),
                true,
            ),
            (
                "noted",
                whole.replace('\n', "\\n\" # nosec: a test\n\""),
                true,
            ),
            ("encrypted", pem(&encrypted), true),
            ("openssh", ssh, true),
            ("pgp", block("PGP PRIVATE KEY BLOCK", &pgp), true),
            ("empty", pem(""), false),
            ("mock", pem("MOCK"), false),
            ("short", pem(&body[..64]), false),
            ("code", pem(&code), false),
            ("public", cert, false),
        ],
    );
}

#[test]
fn text_inside_base64_is_judged_once() {
    let header = encode(br#"{"alg":"example"}"#);
    let jwt = format!("{header}.{}.{}", encode(b"payload"), encode(&[11; 32]));
    let token = ["gh", "p_", &"c4Ax".repeat(9)].concat();
    let capitals = ["AK", "IA", "MQXEWLRP", "JDYKOGTN"].concat();
    check(
        &Project::new(),
        vec![
            ("jwt", jwt, true),
            ("token", token, true),
            ("capitals", capitals, true),
            ("mixed", "aB9xy".repeat(2), true),
            ("sample", ["YOUR", "ACCESS", "TOKEN"].join("_"), false),
            (
                "words",
                ["managed", "user", "access", "token"].join("_"),
                false,
            ),
            ("encoded", encode(b"placeholder"), false),
            ("filled", format!("AKIA{}", "X".repeat(16)), false),
            (
                "bitmap",
                encode(&[&[16, 0, 9][..], &[0; 30], &[7]].concat()),
                false,
            ),
        ],
    );
}

fn secret(path: &str, following: &str) -> Value {
    let cert = encode(block("CERTIFICATE", &der()).as_bytes());
    let value = format!("cert: {cert}");
    let mut found = entry(path, &value);
    found["match"]["context"] = json!(format!("data:\n  {value}\n{following}"));
    found
}

#[test]
fn a_secret_can_hold_a_key_after_its_certificate() {
    let project = Project::new();
    let key = encode(block("PRIVATE KEY", &der()).as_bytes());
    let password = "P9vzt".repeat(4);
    let after = |n| format!("{}  next: {key}", "  note: ok\n".repeat(n));
    let files = [
        ("first", format!("  next: {key}")),
        ("second", format!("  next={password}")),
        ("blank", format!("\n  next: {key}")),
        ("alone", String::new()),
        ("outside", format!("end:\n  next: {key}")),
        ("document", format!("  ---\n  next: {key}")),
        ("nested", format!("    deeper: {key}")),
        ("limit", after(39)),
        ("distant", after(40)),
    ];
    let hits = files.iter().map(|(path, rest)| secret(path, rest));
    project.answer(answer(hits.collect()));
    let report = project.check(&Secrets::default());
    let shown: Vec<_> = report.findings.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(shown, ["blank", "first", "limit", "second"]);
    for hidden in [&key, &password] {
        assert!(!format!("{report:?}").contains(hidden));
        assert!(!serde_json::to_string(&report).unwrap().contains(hidden));
    }
    assert_eq!(report.less_sure.len(), 5);
    assert!(report.findings.iter().all(|f| f.line == Some(1)));
}

#[test]
fn only_an_entry_can_borrow_a_key_from_the_next_line() {
    let project = Project::new();
    let cert = encode(block("CERTIFICATE", &der()).as_bytes());
    let next = "P9vzt".repeat(4);
    let rows = [
        ("assignment", "", format!("cert={cert}"), next.as_str()),
        ("alone", "", format!("cert={cert}"), "empty"),
        ("padding", "", encode(b"placeholder"), &next),
        ("pem", "", block("CERTIFICATE", "Version: 2"), &next),
        ("user", "curl --user ", "name:word".to_owned(), &next),
    ];
    let hits = rows.map(|(path, before, value, sibling)| {
        let mut found = entry(path, &value);
        found["match"]["context"] = json!(format!("{before}{value}\nnext={sibling}"));
        found
    });
    project.answer(answer(hits.into()));
    let report = project.check(&Secrets::default());
    assert_eq!(report.findings.len(), 1);
    assert_eq!(report.findings[0].path, "assignment");
    assert_eq!(report.less_sure.len(), 4);
}

#[test]
fn only_a_piece_of_a_checksum_falls_out() {
    let project = Project::new();
    let mut hits = Vec::new();
    let mixed = |n: u8| encode(&(0..n).map(|i| i.wrapping_mul(73)).collect::<Vec<_>>());
    for (name, prefix, hash) in [
        ("go.sum", "module v1 h1:", mixed(32)),
        ("package-lock.json", "sha512-", mixed(64)),
        ("integrity", "sha384-", mixed(48)),
    ] {
        let mut found = entry(name, &hash[4..24]);
        found["match"]["context"] = json!(format!("{prefix}{hash}\n"));
        hits.push(found);
    }
    let full = ["AK", "IA", "MQXEWLRP", "JDYKOGTN"].concat();
    for (name, before, after) in [
        ("whole", "key=", "\n"),
        ("path", "API/", "/2024"),
        ("url", "Id%3D", "%2F2024"),
        ("json", "\\u003D", "\""),
        ("line", "\\n", "\\n"),
        ("patch", "+", "\n"),
    ] {
        let mut found = entry(name, &full);
        found["match"]["context"] = json!(format!("{before}{full}{after}"));
        hits.push(found);
    }
    project.answer(answer(hits));
    let report = project.check(&Secrets::default());
    let shown: Vec<_> = report.findings.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(shown, ["json", "line", "patch", "path", "url", "whole"]);
    assert_eq!(report.less_sure.len(), 3);
}

#[test]
fn a_value_absent_from_the_context_stands_on_its_own() {
    let project = Project::new();
    let value = "P9vzt".repeat(4);
    let mut encoded = entry("encoded", &value);
    let mut label = entry("label", &["one: YOUR", "ACCESS", "TOKEN"].join("_"));
    let context = format!("data:\n  one: {}\n  two: {value}", encode(value.as_bytes()));
    encoded["match"]["context"] = json!(encode(value.as_bytes()));
    label["match"]["context"] = json!(context);
    project.answer(answer(vec![encoded, label]));
    let report = project.check(&Secrets::default());
    assert_eq!(report.findings.len(), 1);
    assert_eq!(report.findings[0].path, "encoded");
    assert_eq!(report.less_sure.len(), 1);
    assert_eq!(report.less_sure[0].path, "label");
}

#[test]
fn one_place_with_a_key_keeps_the_whole_group() {
    let project = Project::new();
    let value = ["one: YOUR", "ACCESS", "TOKEN"].join("_");
    let first = entry("z", &value);
    let mut later = entry("z", &value);
    later["location"]["start_line"] = json!(2);
    later["match"]["context"] = json!(format!("{value}\ntwo: {}", "P9vzt".repeat(4)));
    project.answer(answer(vec![first.clone(), later]));
    let report = project.check(&Secrets::default());
    assert_eq!(report.findings.len(), 1);
    assert_eq!(report.findings[0].line, Some(1));
    project.answer(answer(vec![first]));
    let report = project.check(&Secrets::default());
    assert!(report.findings.is_empty());
    assert_eq!(report.less_sure.len(), 1);
}

#[test]
fn low_confidence_is_still_available_to_a_project_that_requests_it() {
    let project = Project::new();
    let value = ["YOUR", "ACCESS", "TOKEN"].join("_");
    project.answer(answer(vec![entry("file", &value)]));
    let mut rules = Secrets::default();
    rules.level = Level::Fail;
    let usual = project.check(&rules);
    assert_eq!(usual.verdict, Verdict::Passed);
    assert_eq!(usual.less_sure.len(), 1);
    rules.sure = Sure::Low;
    let low = project.check(&rules);
    assert_eq!(low.verdict, Verdict::Red);
    assert_eq!(low.findings[0].sure, Sure::Low);
    assert_eq!(low.findings[0].fingerprint, Some("a".repeat(64)));
    assert!(!format!("{low:?}").contains(&value));
    assert!(!serde_json::to_string(&low).unwrap().contains(&value));
}
