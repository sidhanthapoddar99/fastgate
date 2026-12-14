use super::*;
use fastgate_diag::codes::run::TARGET_FAILED;

fn first(lines: &[&str]) -> String {
    let mut printed = Printed::default();
    lines.iter().for_each(|line| printed.line(line));
    let failure = Diagnostic::error(&TARGET_FAILED, "target `t`: the build failed");
    let why = printed.explain(&|text| text.replace("secret", "***"), failure);
    let place = why.location.as_ref().map(|at| {
        let numbers = [at.line, at.column].into_iter().flatten();
        let numbers = numbers.map(|number| format!(":{number}"));
        format!("{}{}", at.file.display(), numbers.collect::<String>())
    });
    format!("{} {}", place.unwrap_or_default(), why.cause)
}

#[test]
fn the_first_error_is_the_reason() {
    for (lines, place, text) in [
        (
            &[
                "[ 50%] Building C object a.c.o",
                "/p/a.c: In function 'main':",
                "/p/a.c:3:12: warning: unused",
                "/p/a.c:4:9: error: 'secret' undeclared",
                "/p/b.c:1:1: error: another",
            ][..],
            "/p/a.c:4:9",
            "error: '***' undeclared",
        ),
        (
            &["/p/a.c:2:10: fatal error: x.h: No such file or directory"],
            "/p/a.c:2:10",
            "x.h",
        ),
        (
            &["C:\\p\\a.c(4,9): error C2065: 'x': undeclared identifier"],
            "C:\\p\\a.c:4:9",
            "C2065",
        ),
        (
            &["C:\\p\\a.c(4): error C2065: 'x': undeclared identifier"],
            "C:\\p\\a.c:4",
            "C2065",
        ),
        (
            &[
                "CMake Error at CMakeLists.txt:7 (message):",
                "  needs",
                "  a moon",
                "",
                "-- Configuring incomplete, errors occurred!",
            ],
            "CMakeLists.txt:7",
            "needs a moon",
        ),
        (
            &["CMake Error: Could not find CMAKE_ROOT"],
            "",
            "Could not find CMAKE_ROOT",
        ),
        (
            &["/usr/bin/ld: a.o: undefined reference to `limit'"],
            "",
            "undefined reference to `limit'",
        ),
        (
            &[
                "/usr/bin/ld: a.o: undefined reference to `limit'",
                "collect2: error: ld returned 1 exit status",
            ],
            "",
            "linking failed: undefined reference to `limit'",
        ),
        (&["make: *** [all] Error 2"], "", "the build failed"),
    ] {
        let said = first(lines);
        assert!(said.contains(place) && said.contains(text), "{said}");
        assert!(
            !said.contains("another") && !said.contains("secret"),
            "{said}"
        );
    }
}
