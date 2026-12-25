use crate::config::{Find, LoadOptions, load, test_project};

fn load_err(service: &str, group_res: &str) -> Result<(), String> {
    let dir = tempfile::tempdir().expect("tempdir");
    let res = format!("services:\n  server:\n{service}");
    let boundary = format!(
        "paths: ['**']\ncustom:\n  a: {{ type: test, run: ['true', '{{file}}'], each: ['a.txt'], reads: [], resources: [{group_res}] }}\n"
    );
    test_project::write(
        dir.path(),
        &[
            ("resources/web.yaml", &res),
            ("boundaries/api.yaml", &boundary),
        ],
    );
    std::fs::write(dir.path().join("a.txt"), "one\n").expect("write");
    load(&LoadOptions::files_only(Find::Upward(
        dir.path().to_owned(),
    )))
    .map(|_| ())
    .map_err(|diags| {
        diags
            .iter()
            .map(|d| format!("{} {}", d.code.id, d.cause))
            .collect::<Vec<_>>()
            .join("\n")
    })
}

#[test]
fn background_service_refuses_fresh_copies_when_config_is_read() {
    let with_refresh = "    run:\n      - { run: ['true'], background: true }\n    ready: ['true']\n    refresh:\n      run: ['true']\n";
    let without_refresh =
        "    run:\n      - { run: ['true'], background: true }\n    ready: ['true']\n";
    // Shared (no refresh) is fine.
    load_err(with_refresh, "web.server").expect("shared background service is allowed");

    // Both `refresh: true` and `refresh: each-test` are refused at config load with what to write instead.
    for (svc, asked) in [
        (with_refresh, "web.server: { refresh: true }"),
        (with_refresh, "web.server: { refresh: each-test }"),
        (without_refresh, "web.server: { refresh: true }"),
    ] {
        let err = load_err(svc, asked).expect_err(&format!("must refuse {asked}"));
        assert!(err.contains("FG2013"), "{err}");
        assert!(err.contains("background: true"), "{err}");
        assert!(
            err.contains("`run` and `cleanup`"),
            "must say what to write instead: {err}"
        );
    }
}
