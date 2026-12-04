use super::*;
use std::fs;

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

fn assert_redacted(text: &str) {
    assert!(
        !text.contains(TOKEN),
        "the cache reason leaked the synthetic token"
    );
    assert!(text.contains("cache-[redacted]"), "{text}");
}
