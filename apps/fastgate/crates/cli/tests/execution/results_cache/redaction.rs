use super::*;
use std::{fs, process::Output};

const TOKEN: &str = "neon-fg-test-api-token";

#[test]
#[ignore = "requires the user systemd manager"]
fn neon_run_redacts_a_secret_in_a_changed_input_path() {
    let fixture = Sample::new();
    let root = fixture.dir.path();
    let path = format!("cache-{TOKEN}");
    fs::write(root.join("fastgate.toml"), format!(
        "[target.t]\nrunner = \"command\"\ncommand = [\"/bin/true\"]\ncache-inputs = \"declared\"\nreads = [{path:?}]\n"
    )).unwrap();
    fs::write(root.join(&path), "before").unwrap();
    let run = || {
        fixture.json_env(
            &["run", "--cache", "--why", "t"],
            &[
                ("FASTGATE_GUARD", "required"),
                ("FASTGATE_CACHE_SAMPLE_BPS", "0"),
                ("API_TOKEN", TOKEN),
                crate::common::LIGHT_JOBS,
            ],
        )
    };
    let (first, out) = run();
    assert_eq!(code(&out), 0, "{first}");
    assert_eq!(first["cache"][0]["decision"], "miss", "{first}");
    fs::write(root.join(path), "after").unwrap();
    let (edited, out) = run();
    assert_eq!(code(&out), 0, "{edited}");
    assert_eq!(edited["cache"][0]["decision"], "miss", "{edited}");
    let retained = Path::new(edited["run_dir"].as_str().unwrap()).join("cache.json");
    assert_redacted(&fs::read_to_string(retained).unwrap());
    assert_redacted(&stdout(&out));
}

#[test]
#[ignore = "requires supported strace and the CTL memory scope"]
fn neon_ctl_redacts_a_secret_in_a_traced_external_lookup_path() {
    let fixture = Sample::new();
    let root = fixture.dir.path();
    let outside = tempfile::tempdir().unwrap();
    let lock = fs::File::create(root.join(".git/ctl-gate.lock")).unwrap();
    rustix::fs::flock(&lock, rustix::fs::FlockOperation::LockExclusive).unwrap();
    let one = || ctl_run(&fixture, outside.path());
    let first = one();
    assert_eq!(code(&first), 0, "{:?}", first.stderr);
    assert!(String::from_utf8_lossy(&first.stderr).contains("saved pass"));
    fs::write(outside.path().join(format!("cache-{TOKEN}")), "").unwrap();
    let edited = one();
    assert_eq!(code(&edited), 0, "{:?}", edited.stderr);
    assert_redacted(&String::from_utf8_lossy(&edited.stderr));
}

fn ctl_run(fixture: &Sample, outside: &Path) -> Output {
    fixture
        .command()
        .args([
            "__ctl-test-cache",
            "fixture",
            "--",
            "/bin/sh",
            "-c",
            "test -e \"$1/cache-$API_TOKEN\" || :",
            "lookup",
        ])
        .arg(outside)
        .env("API_TOKEN", TOKEN)
        .env("FASTGATE_CTL_CACHE_JSON", "1")
        .env("FASTGATE_CACHE_SAMPLE_BPS", "0")
        .output()
        .unwrap()
}

fn assert_redacted(text: &str) {
    assert!(
        !text.contains(TOKEN),
        "the cache reason leaked the synthetic token"
    );
    assert!(text.contains("cache-[redacted]"), "{text}");
}
