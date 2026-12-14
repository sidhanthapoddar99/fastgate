//! A case whose crash ends its whole test program.

use super::{project, run};
use serde_json::Value;

const HEAD: &str = "package fixture\nimport (\"os\"; \"syscall\"; \"testing\"; \"time\")\n\
    var _ = os.Exit\nvar _ = syscall.Kill\nvar _ = time.Sleep\n\
    func TestFine(t *testing.T) {}\n";

/// Each case that did not pass, with its reason.
fn cases(doc: &Value) -> Vec<String> {
    let rows = doc["failures"].as_array().into_iter().flatten();
    let text = |row: &Value, key: &str| row[key].as_str().unwrap_or_default().to_owned();
    rows.map(|row| format!("{}: {}", text(row, "case"), text(row, "why")))
        .collect()
}

#[test]
fn a_crash_fails_the_case_that_ran() {
    for (body, said) in [
        (
            "syscall.Kill(os.Getpid(), syscall.SIGABRT); select {}",
            "SIGABRT",
        ),
        ("os.Exit(3)", "the test program ended"),
        (
            "go func() { panic(\"elsewhere\") }(); select {}",
            "elsewhere",
        ),
    ] {
        let sample = project(&format!("{HEAD}func TestDies(t *testing.T) {{ {body} }}\n"));
        let (doc, exit) = run(&sample, sample.dir.path(), &[], &[]);
        assert_eq!(exit, 1, "{body}: {doc:#}");
        assert_eq!(cases(&doc), ["example.test/fixture TestDies: failed"]);
        assert_eq!(doc["cases"]["passed"], 1, "{body}: {doc:#}");
        assert!(
            doc["failures"].to_string().contains(said),
            "{body}: {doc:#}"
        );
    }
}

#[test]
fn a_kill_from_outside_is_no_result() {
    let body = "syscall.Kill(os.Getpid(), syscall.SIGKILL); select {}";
    let sample = project(&format!("{HEAD}func TestDies(t *testing.T) {{ {body} }}\n"));
    let (doc, exit) = run(&sample, sample.dir.path(), &[], &[]);
    assert_eq!(exit, 3, "{doc:#}");
    assert_eq!(cases(&doc), ["example.test/fixture TestDies: no_result"]);
}

/// Go names the one that panicked. The others had begun and give no result.
#[test]
fn a_panic_among_parallel_cases_fails_only_its_own() {
    let source = format!(
        "{HEAD}func TestSlow(t *testing.T) {{ t.Parallel(); time.Sleep(20 * time.Second) }}\n\
         func TestPanics(t *testing.T) {{ t.Parallel(); time.Sleep(100 * time.Millisecond); panic(\"here\") }}\n"
    );
    let sample = project(&source);
    let (doc, exit) = run(&sample, sample.dir.path(), &[], &[]);
    assert_eq!(exit, 1, "{doc:#}");
    assert_eq!(cases(&doc), ["example.test/fixture TestPanics: failed"]);
    let told = doc.to_string();
    assert!(
        told.contains("so `example.test/fixture TestSlow` gave no result"),
        "{doc:#}"
    );
}
