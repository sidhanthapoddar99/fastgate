//! Tests that the project's skip list leaves out of a CTest run.

use super::project::Project;

const LISTS: &str = "
cmake_minimum_required(VERSION 3.15)
project(fixture C)
enable_testing()
add_executable(modes modes.c)
add_test(NAME fail COMMAND modes fail)
add_test(NAME fail_not COMMAND modes pass)
add_test(NAME up COMMAND modes pass)
add_test(NAME needs COMMAND modes pass)
set_tests_properties(up PROPERTIES FIXTURES_SETUP db)
set_tests_properties(needs PROPERTIES FIXTURES_REQUIRED db)
";
const MAIN: &str = "#include <string.h>\n\
    int main(int n, char **w) { return n > 1 && !strcmp(w[1], \"fail\"); }\n";

fn skip(case: &str) -> String {
    format!("- {{ case: '{case}', reason: r, until: 2999-01-01 }}\n")
}

#[test]
fn the_list_leaves_out_one_test_and_refuses_one_that_others_need() {
    let Some(project) = Project::new(&[("CMakeLists.txt", LISTS), ("modes.c", MAIN)]) else {
        return;
    };
    project.write(".fastgate/skip.yaml", &skip("modes fail"));
    let (doc, exit) = project.run(&["c.unit"]);
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(doc["cases"]["passed"], 3, "{doc:#}");
    assert_eq!(doc["cases"]["skipped"], 1, "{doc:#}");
    assert_eq!(doc["targets"][0]["skip_list"][0]["case"], "modes fail");
    assert_eq!(project.run(&["c.unit", "--case", "modes fail"]).1, 1);

    let both = skip("modes fail") + &skip("modes up");
    project.write(".fastgate/skip.yaml", &both);
    let (doc, exit) = project.run(&["c.unit"]);
    assert_eq!(exit, 3, "{doc:#}");
    assert!(
        doc.to_string().contains("sets up or cleans up a fixture"),
        "{doc:#}"
    );

    let all = ["fail", "fail_not", "up", "needs"].map(|name| skip(&format!("modes {name}")));
    project.write(".fastgate/skip.yaml", &all.concat());
    let (doc, exit) = project.run(&["c.unit"]);
    assert_ne!(exit, 0, "{doc:#}");
    assert_eq!(doc["cases"]["passed"], 0, "{doc:#}");
}
