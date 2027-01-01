use super::*;

#[test]
fn run_reserve_flag_is_attributed_and_recorded_for_one_run() {
    let project = fast_and_slow();
    let home = project.home.path().join("fastgate");
    let env = [
        common::FIXED_QUEUE,
        ("FASTGATE_HOME", home.to_str().unwrap()),
    ];
    check_flag_source(&project, &env);
    let log = project.home.path().join("fastgate/logs/now/run.log");
    let (doc, out) = project.json(
        &[
            "run",
            "api.fast",
            "--no-cache",
            "--json",
            "--log",
            log.to_str().unwrap(),
            "--set",
            "reserve.cpu=0",
            "--set",
            "reserve.memory=5%",
            "--set",
            "reserve.memory-floor=1GiB",
        ],
        &env,
    );
    assert!(out.status.success(), "{doc}");
    let expected = serde_json::json!({"cpu":"0","memory":"5%","memory_floor":"1GiB","source":"CPU from command line, memory from command line"});
    assert_eq!(doc["reserve"], expected);
    assert_eq!(doc["width"], 16);
    let recorded: Value =
        serde_json::from_slice(&std::fs::read(log.with_file_name("run.report.json")).unwrap())
            .unwrap();
    assert_eq!(recorded["reserve"], expected);
    let (next, out) = project.json(&["run", "api.fast", "--json", "--no-cache"], &env);
    assert!(out.status.success(), "{next}");
    assert_eq!(next["reserve"]["cpu"], "25%");
    assert_eq!(next["width"], 12);
}

#[test]
fn run_reserve_allows_a_whole_machine_only_by_request() {
    let project = fast_and_slow();
    for (extra, expected) in [(&["--set", "reserve.cpu=0"][..], 16), (&[][..], 12)] {
        let args = [
            &[
                "queue",
                "exec",
                "--json",
                "--no-wait",
                "--threads",
                "1-16",
                "--memory",
                "64MiB",
            ][..],
            extra,
            &["--", "true"],
        ]
        .concat();
        let (doc, out) = project.json(&args, &[common::FIXED_QUEUE]);
        assert!(out.status.success(), "{doc}");
        assert_eq!(doc["exec"]["threads"], expected, "{doc}");
    }
}

fn check_flag_source(project: &Project, env: &[(&str, &str)]) {
    for effective in [false, true] {
        let mut args = vec!["config", "show", "--json", "--set", "reserve.cpu=0"];
        if effective {
            args.push("--effective");
        }
        let (doc, out) = project.json(&args, env);
        assert!(out.status.success(), "{doc}");
        assert!(
            doc["values"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["key"] == "reserve.cpu"
                    && r["value"] == "0"
                    && r["source"]["flag"] == "--set reserve.cpu=0"),
            "{doc}"
        );
    }
}

#[test]
fn ci_uses_everything_unless_a_setting_says_otherwise() {
    let project = fast_and_slow();
    let home = project.home.path().join("fastgate");
    std::fs::create_dir_all(&home).unwrap();
    let env = [
        common::FIXED_QUEUE,
        ("CI", "true"),
        ("FASTGATE_HOME", home.to_str().unwrap()),
    ];
    let log = home.join("logs/ci/run.log");
    let (doc, out) = project.json(
        &[
            "run",
            "api.fast",
            "--no-cache",
            "--json",
            "--log",
            log.to_str().unwrap(),
        ],
        &env,
    );
    assert!(out.status.success(), "{doc}");
    assert_eq!(doc["width"], 16);
    assert_eq!(doc["reserve"]["source"], "CI: nothing kept free");
    assert!(
        std::fs::read_to_string(log)
            .unwrap()
            .contains("CI: nothing kept free")
    );
    for (setting, cpu, ram) in [
        ("{}", 16, 0),
        ("{cpu: 25%}", 12, 0),
        ("{memory: 2GiB}", 16, 2u64 << 30),
        ("{cpu: 0%, memory: 0%}", 16, 0),
    ] {
        std::fs::write(home.join("fastgate.yaml"), format!("reserve: {setting}\n")).unwrap();
        let (doc, out) = project.json(&["queue", "--json"], &env);
        assert!(out.status.success(), "{doc}");
        let b = &doc["queue"]["budget"];
        assert_eq!(b["threads"], cpu, "{doc}");
        assert_eq!(b["reserve_memory"], ram);
        assert_eq!(b["floor"], 1536u64 << 20);
        if setting == "{}" {
            let (doctor, out) = project.json(&["doctor", "--json"], &env);
            assert!(out.status.success(), "{doctor}");
            assert_eq!(doctor["reserve"]["source"], doc["reserve"]["source"]);
        }
    }
}
