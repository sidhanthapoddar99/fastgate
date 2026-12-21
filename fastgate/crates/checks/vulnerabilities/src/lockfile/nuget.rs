//! `packages.lock.json`, one list of packages for each framework a .NET project builds for.

use super::Lock;
use super::graph::{From, Graph};
use serde_json::Value;
use std::collections::HashMap;

pub(super) fn read(text: &str) -> Result<Lock, String> {
    // Visual Studio can write a byte order mark.
    let text = text.trim_start_matches('\u{feff}');
    let file: Value = serde_json::from_str(text).map_err(|e| format!("it is not JSON: {e}"))?;
    let version = file["version"].as_u64();
    if !matches!(version, Some(1 | 2)) {
        return Err("its version is not one fastgate reads".to_owned());
    }
    let frameworks = file["dependencies"]
        .as_object()
        .ok_or("it lists no framework")?;
    let mut graph = Graph::default();
    for (framework, packages) in frameworks {
        let packages = (packages.as_object())
            .ok_or_else(|| format!("its packages for `{framework}` are not a list of names"))?;
        let project = graph.add("", "", From::Project);
        let mut at = HashMap::new();
        for (name, entry) in packages {
            let from = match entry["type"].as_str() {
                Some("Project") => From::Project,
                _ => From::Registry,
            };
            let version = entry["resolved"].as_str().unwrap_or_default();
            if from == From::Registry && version.is_empty() {
                return Err(format!("it holds `{name}` without a version"));
            }
            let number = graph.add(name, version, from);
            at.insert(name.to_lowercase(), number);
            if entry["type"] == "Direct" {
                graph.link(project, number, false);
            }
        }
        for (name, entry) in packages {
            let by = at[&name.to_lowercase()];
            for need in entry["dependencies"]
                .as_object()
                .into_iter()
                .flat_map(|needs| needs.keys())
            {
                if let Some(to) = at.get(&need.to_lowercase()) {
                    graph.link(by, *to, false);
                }
            }
        }
    }
    Ok(graph.lock(None))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_framework_is_read_and_a_version_counts_once() {
        let framework = r#"{
            "Web": { "type": "Direct", "requested": "[1.0.0, )", "resolved": "1.0.0", "dependencies": { "deep": "2.0.0" } },
            "Deep": { "type": "Transitive", "resolved": "2.0.0" },
            "lib": { "type": "Project" }
        }"#;
        let lock = read(&format!(
            "\u{feff}{{ \"version\": 1, \"dependencies\": {{ \"net8.0\": {framework}, \"net9.0\": {framework} }} }}"
        ))
        .expect("reads");
        let seen: Vec<_> = (lock.packages.iter())
            .map(|p| (p.name.as_str(), p.by.as_deref()))
            .collect();
        assert_eq!(seen, [("Deep", Some("Web")), ("Web", Some("Web"))]);
        for strange in [
            "{}",
            r#"{ "version": 3, "dependencies": {} }"#,
            r#"{ "version": 1, "dependencies": { "net8.0": "x" } }"#,
        ] {
            assert!(read(strange).is_err(), "{strange}");
        }
    }
}
