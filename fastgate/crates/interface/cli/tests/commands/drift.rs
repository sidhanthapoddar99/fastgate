use crate::common::{Sample, code, commit};

#[test]
fn drift_from_a_subfolder_checks_the_whole_project() {
    let sample = Sample::new();
    sample.write("app/main.c", "int main;\n");
    sample.write("lib/limits.txt", "max-items = 10\n");
    commit(sample.dir.path(), "base");
    sample.write("lib/limits.txt", "max-items = 20\n");
    for folder in [".", "lib", "app"] {
        let (doc, out) = sample.json(&["--dir", folder, "drift"]);
        assert_eq!(code(&out), 1, "{folder}: {doc:#}");
        let findings = doc["diagnostics"].as_array().unwrap();
        assert!(
            findings.iter().any(|d| d["code"] == "FG1017"),
            "{folder}: {doc:#}"
        );
    }
}
