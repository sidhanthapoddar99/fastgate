//! A real xdist controller must see exactly one independent server per worker.
use super::*;
use crate::common::{assert_json_exit, bounded, commit};

const CHECK: &str = r#"
import os
from urllib.parse import urlparse

def test_binding(worker_id):
    assert os.environ["PYTEST_XDIST_WORKER_COUNT"] == "2"
    assert worker_id in ("gw0", "gw1")
    assert not any(key.startswith("PG") for key in os.environ)
    urls = os.environ["WORKER_URLS"].split()
    ports = {urlparse(url).port for url in [os.environ["DATABASE_URL"], *urls]}
    assert len(urls) == 2 and len(ports) == 3
    assert all(urlparse(url).hostname == "127.0.0.1" for url in urls)
    print(urls)
"#;

#[test]
#[ignore = "requires FG_PYTEST_PYTHON with pytest and pytest-xdist and Docker"]
fn pytest_controller_releases_its_servers_even_after_a_failed_case() {
    let (sample, _fixture) = database_sample();
    let python = std::env::var("FG_PYTEST_PYTHON").unwrap();
    let config = format!(
        r#"
[target.py]
runner = "pytest"
executable = "{python}"
database = "d"
worker-urls-env = "WORKER_URLS"
threads = 2
split = false
cache-inputs = "never"
budget = "1m"
{}
"#,
        &DATABASE[DATABASE.find("[database.d]").unwrap()..]
    );
    sample.write("fastgate.toml", &bounded(config));
    sample.write("test_db.py", CHECK);
    sample.write("test_second.py", CHECK);
    commit(sample.dir.path(), "a worker pool");
    for exit in [0, 1] {
        check(&sample, exit);
        sample.write("test_db.py", &format!("{CHECK}\n    assert False\n"));
    }
}

fn check(sample: &Sample, exit: i32) {
    let mut command = sample.kept_command();
    command.env("FG_TEST_COLD_MEMORY_MIB", "4096");
    let host = docker_host();
    let out = command
        .env("DOCKER_HOST", &host)
        .env("PGSERVICE", "dummy")
        .args(["run", "py", "--json", "--no-fail-fast"])
        .output()
        .unwrap();
    let report = assert_json_exit(&out, exit);
    let raw = regex::Regex::new(":[0-9a-f]{64}@").unwrap();
    assert!(!raw.is_match(&report.to_string()));
    let log = std::fs::read_to_string(report["targets"][0]["log"].as_str().unwrap()).unwrap();
    assert!(!raw.is_match(&log));
    let status = sample.run_env(&["db", "status", "--json"], &[("DOCKER_HOST", &host)]);
    let status = assert_json_exit(&status, 0);
    for server in status["db"]["servers"].as_array().unwrap() {
        for shard in server["shards"].as_array().unwrap() {
            assert_eq!(shard["runs"], serde_json::json!([]));
            assert_eq!(shard["copies"], serde_json::json!([]));
        }
    }
}
