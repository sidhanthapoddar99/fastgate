//! `fastgate check --reads` off Linux: no observer can watch the files a check opens, so it
//! says so and exits 3 rather than print an empty list.

use crate::common::{Sample, document};

#[test]
fn without_an_observer_the_report_is_exit_3_and_says_why() {
    let sample = Sample::with_config(&[(
        "boundaries/b.yaml",
        "paths: ['**']\ncustom:\n  t: { type: test, run: [git, --version], reads: [] }\n",
    )]);
    let out = sample
        .kept_command()
        .args(["check", "--json", "--reads", "b.t"])
        .output()
        .unwrap();
    let (doc, exit) = document(&out);
    assert_eq!(exit, 3, "{doc}");
    assert_eq!(doc["diagnostics"][0]["code"], "FG2055", "{doc}");
    assert!(
        doc.get("reads").is_none_or(|reads| reads.is_null()),
        "{doc}"
    );
}
