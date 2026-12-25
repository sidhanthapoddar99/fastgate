use super::*;

const RANGE: &str = "copies: {min: 2, max: 9}\n";
const READY: &str = "ready: [{run: [publish]}]\n";
const OTHER: &str = ".fastgate/resources/second.yaml";

#[test]
fn copies_range_validation_and_binding() {
    let recipe = format!("{RANGE}{SERVICE}{READY}");
    let suite = format!("{BOUND}[target.t]\nrunner='pytest'\nsplit=false\nparallel=true\n");
    let loaded = loads(&[(MAIL, &recipe), (API, &suite)]);
    for rows in [
        crate::config::show::set_values(&loaded),
        crate::config::show::effective(&loaded),
    ] {
        for (key, value) in [("min", 2), ("max", 9)] {
            let name = format!("resource.mail.copies.{key}");
            assert!(
                rows.iter().any(|row| row.key == name && row.value == value),
                "{name}"
            );
        }
    }
    loads(&[
        (MAIL, &recipe),
        (API, &format!("{suite}args=['--max-worker-restart=0']")),
    ]);
    let two = suite.replace("['mail']", "['mail','second']");
    loads(&[
        (MAIL, &recipe),
        (API, &two),
        (OTHER, &format!("share: run\n{SERVICE}")),
    ]);
    for wrong in [
        recipe.replace("min: 2", "min: 1"),
        recipe.replace("max: 9", "max: 1"),
        recipe.replace("min: 2,", ""),
        recipe.replace("max: 9", "max: 9, other: 3"),
        recipe.replace(READY, ""),
        format!("share: run\n{recipe}"),
        format!("max-copies: 10\n{recipe}"),
        format!("prepare: [{{run: [start]}}]\nrelease: [{{run: [stop]}}]\n{recipe}"),
    ] {
        let errors = refused(&[(MAIL, &wrong), (API, &suite)]);
        assert!(errors.iter().any(|e| e.1 == MAIL), "{errors:?}");
    }
    for invalid in [
        api(BOUND),
        suite.replace("split=false", "split=true"),
        suite
            .replace("pytest", "rust")
            .replace("split=false", "packages=['mail']"),
        format!("{suite}args=['--max-worker-restart=1']"),
        format!("{suite}args=['-f']"),
        format!("{suite}args=['--looponfail']"),
        format!("{suite}args=['-n0']"),
        format!("{suite}args=['--numprocesses=8']"),
    ] {
        let errors = refused(&[(MAIL, &recipe), (API, &invalid)]);
        assert!(errors.iter().any(|e| e.3.contains("copies")), "{errors:?}");
    }
    for other in [SERVICE, &recipe] {
        refused(&[(MAIL, &recipe), (API, &two), (OTHER, other)]);
    }
    refused(&[
        (MAIL, &recipe.replace("min: 2", "min: 4")),
        (API, &suite.replace("parallel=true", "parallel=false")),
    ]);
}

/// Each process of a whole pytest suite has a copy of every private resource, pytest-xdist's
/// controller too. A resource of the run is there once.
#[test]
fn a_whole_pytest_suite_needs_a_copy_for_each_of_its_processes() {
    let suite = |args: &str| {
        format!("{BOUND}[target.t]\nrunner='pytest'\nsplit=false\nthreads=1\nargs=[{args}]\n")
    };
    loads(&[(MAIL, SERVICE), (API, &suite(""))]);
    let none = suite("'--numprocesses=1','--numprocesses=0'");
    loads(&[(MAIL, SERVICE), (API, &none)]);
    let mut taken = Vec::new();
    for args in [
        "'-n','2'",
        "'-nauto'",
        "'--tx=popen'",
        "'--numprocesses=0','--numprocesses=1'",
    ] {
        let (_dir, loaded) = project(&[(MAIL, SERVICE), (API, &suite(args))]);
        let told = |fault: &Diagnostic| fault.cause.contains("controller");
        if !loaded.is_err_and(|faults| faults.iter().any(told)) {
            taken.push(args);
        }
    }
    assert!(taken.is_empty(), "{taken:?}");

    let three = format!("copies: 3\n{SERVICE}{READY}");
    let two = suite("'--numprocesses=2'");
    loads(&[(MAIL, &three), (API, &two)]);
    let both = two.replace("['mail']", "['mail','second']");
    let second = |share: &str| format!("share: {share}\n{SERVICE}");
    let why = refused(&[(MAIL, &three), (API, &both), (OTHER, &second("per-worker"))]);
    assert!(
        why.iter().any(|e| e.3.contains("resource second")),
        "{why:?}"
    );
    loads(&[(MAIL, &three), (API, &both), (OTHER, &second("run"))]);
}
