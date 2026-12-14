//! The tool's own words, where it ends before it reports, and where it reports a file that does
//! not load.

use super::*;

#[test]
fn a_tool_that_stops_before_its_report_is_quoted_with_the_place() {
    let project = Project::new("runner = 'vitest'");
    project
        .sample
        .write("vitest.config.ts", "export default {\n");
    write(project.bin.path(), "report", "");
    project.ends(
        1,
        "failed to load config from /r/vitest.config.ts\n\n[PARSE_ERROR] Error: Unexpected token\n   ╭─[ vitest.config.ts:1:17 ]\n",
    );
    let (doc, exit) = project.run(&[]);
    assert_eq!(exit, 3, "{doc:#}");
    says(&doc, "FG6021", "[PARSE_ERROR] Error: Unexpected token");
    let place = &doc["diagnostics"][0]["location"];
    assert_eq!(place["file"], "vitest.config.ts", "{doc:#}");
    assert_eq!(place["line"], 1, "{doc:#}");
}

#[test]
fn a_tool_that_names_no_error_is_quoted_by_its_last_lines() {
    let project = Project::new("runner = 'bun'");
    project.ends(
        1,
        "No tests found!\nTests need \".test\" in their file name\n",
    );
    let (doc, exit) = project.run(&[]);
    assert_eq!(exit, 3, "{doc:#}");
    says(&doc, "FG6021", "in their file name");
}

#[test]
fn an_error_between_the_cases_has_its_place() {
    let project = Project::new("runner = 'bun'");
    project
        .sample
        .write("src/price.ts", "export const x = );\n");
    let at = project.sample.dir.path().join("src/price.ts");
    project.ends(
        1,
        &format!(
            "# Unhandled error between tests\n---\nerror: Unexpected )\n    at {}:1:18\n---\n",
            at.display()
        ),
    );
    let (doc, exit) = project.run(&[]);
    assert_eq!(exit, 1, "{doc:#}");
    says(&doc, "FG6012", "Unexpected )");
    let place = &doc["diagnostics"][0]["location"];
    assert_eq!(place["file"], "src/price.ts", "{doc:#}");
    assert_eq!(place["column"], 18, "{doc:#}");
}

#[test]
fn a_file_that_does_not_parse_is_named_before_the_advice() {
    let project = Project::new("runner = 'jest'");
    project.sample.write("src/price.js", "const x = ;\n");
    let at = project.sample.dir.path().join("src/price.js");
    let output = format!(
        "Jest encountered an unexpected token\\n\\nadvice\\n\\nmore\\n\\nSyntaxError: {}: Unexpected token (1:10)\\n",
        at.display()
    );
    let case = format!(
        r#"{{"t":"case","file":"a.test.ts","name":"","outcome":"failed","ms":1.5,"attempts":1,"message":"{output}","output":"{output}"}}"#
    );
    project.reports(&[&case]);
    project.ends(1, "");
    let (doc, exit) = project.run(&["--no-fail-fast"]);
    assert_eq!(exit, 1, "{doc:#}");
    let failure = &doc["failures"][0];
    let cause = failure["cause"][0].as_str().expect("a cause");
    assert!(cause.starts_with("SyntaxError: "), "{doc:#}");
    assert_eq!(failure["location"], "src/price.js:1:10", "{doc:#}");
}
