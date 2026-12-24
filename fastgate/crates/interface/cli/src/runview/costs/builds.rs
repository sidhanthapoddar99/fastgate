//! The builds that served more than one target of a run, and what each target waited for before its
//! own work began.

use super::{rows, targets};
use crate::runview::proof;
use fastgate_analytics::commands::{BuildUse, Held};
use fastgate_analytics::outcome;
use fastgate_base::wait_for::WaitFor;
use serde_json::Value;
use std::time::Duration;

/// Each target's use of a build that another one made. `None` when no target of the run says what it
/// did, as when each of them reused a pass.
pub(super) fn used(tests: &Value, started_ms: i64) -> Option<Vec<BuildUse>> {
    let mut told = rows(tests, "targets")
        .filter(|t| targets::told(t))
        .peekable();
    told.peek()?;
    let of_target = |target| {
        let name = target_name(target);
        let one = move |row| use_of(name?, row, started_ms);
        rows(target, "shared_builds").filter_map(one)
    };
    Some(told.flat_map(of_target).collect())
}

fn target_name(target: &Value) -> Option<&str> {
    target["name"].as_str()
}

fn use_of(target: &str, row: &Value, started_ms: i64) -> Option<BuildUse> {
    let ms = |key: &str| row[key].as_u64().map(Duration::from_millis);
    let status = match row["passed"].as_bool()? {
        true => outcome::PASSED,
        false => outcome::FAILED,
    };
    let packages = rows(row, "packages").filter_map(Value::as_str);
    Some(BuildUse {
        target: target.to_owned(),
        maker: row["made_by"].as_str()?.to_owned(),
        status: status.to_owned(),
        packages: packages.map(str::to_owned).collect(),
        start: proof::since(started_ms, row["started_ms"].as_i64()?),
        wall: ms("wall_ms")?,
        cpu: ms("cpu_ms"),
        waited: ms("waited_ms")?,
    })
}

/// What kept `target` from its start.
pub(super) fn held(target: &Value) -> Held {
    let queued = target["in_run_queue_ms"].as_u64();
    let word = target["in_run_queue_reason"].as_str();
    Held {
        queued: queued.map(Duration::from_millis),
        queued_for: word.and_then(WaitFor::of).map(|why| why.word().to_owned()),
        room: (target["start_wait"]["waited_ms"].as_u64()).map(Duration::from_millis),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn build(by: &str) -> Value {
        json!({
            "made_by": by, "packages": ["api", "web"], "started_ms": 3_500, "wall_ms": 16_000,
            "cpu_ms": null, "passed": true, "waited_ms": 14_000,
        })
    }

    #[test]
    fn a_target_says_which_build_of_another_one_it_used_and_how_long_it_waited() {
        let doc = json!({"targets": [
            {"name": "api-tests", "wall_ms": 25_000.0},
            {"name": "web-tests", "wall_ms": 20_000.0, "shared_builds": [build("api-tests")]},
        ]});
        let ms = Duration::from_millis;
        let one = BuildUse {
            target: "web-tests".into(),
            maker: "api-tests".into(),
            status: "passed".into(),
            packages: vec!["api".into(), "web".into()],
            start: ms(2_500),
            wall: ms(16_000),
            cpu: None,
            waited: ms(14_000),
        };
        assert_eq!(used(&doc, 1_000), Some(vec![one]));
    }

    #[test]
    fn a_run_whose_targets_shared_no_build_is_not_one_that_says_nothing_of_them() {
        let ran = json!({"targets": [{"name": "a", "wall_ms": 5.0}]});
        assert_eq!(used(&ran, 0), Some(vec![]));
        for silent in [
            json!({"name": "a", "wall_ms": 0.0}),
            json!({"name": "a", "wall_ms": 0.1, "reused": {"origin": "1"}}),
            json!({"name": "a", "wall_ms": 5.0, "state": "stopped"}),
        ] {
            assert_eq!(used(&json!({"targets": [silent]}), 0), None);
        }
        assert_eq!(used(&json!({}), 0), None);
    }

    #[test]
    fn a_wait_before_the_start_keeps_its_time_and_a_word_that_is_known() {
        let ms = Duration::from_millis;
        let waited = json!({
            "in_run_queue_ms": 40, "in_run_queue_reason": "threads",
            "start_wait": {"waited_ms": 7},
        });
        let told = Held {
            queued: Some(ms(40)),
            queued_for: Some("threads".into()),
            room: Some(ms(7)),
        };
        assert_eq!(held(&waited), told);
        let odd = json!({"in_run_queue_ms": 40, "in_run_queue_reason": "moon"});
        assert_eq!(held(&odd).queued_for, None);
        assert_eq!(held(&json!({})), Held::default());
    }
}
