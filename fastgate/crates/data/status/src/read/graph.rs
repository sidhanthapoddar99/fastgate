//! What the targets of a kept run needed, as the document shows it.

use crate::doc::{BuildUser, RunGraph, ScriptCost, SharedBuild, TargetNeeds, UnitCost};
use fastgate_analytics::commands as kept;
use fastgate_base::time::millis;

pub(super) fn of(graph: &kept::Graph, units: &[kept::UnitCost]) -> RunGraph {
    let script = |s: &kept::StepCost| ScriptCost {
        kind: s.kind.clone(),
        name: s.step.clone(),
        status: s.status.clone(),
        start_ms: s.start.map(millis),
        wall_ms: millis(s.wall),
        waited_ms: s.start_wait.map(millis),
    };
    let target = |t: &kept::Needs| TargetNeeds {
        kind: t.kind.clone(),
        target: t.target.clone(),
        needs: t.scripts.clone(),
        first_red_ms: t.first_red.map(millis),
    };
    let unit = |u: &kept::UnitCost| UnitCost {
        kind: u.step.clone(),
        name: u.unit.clone(),
        status: u.status.clone(),
        reused: u.reused,
        wall_ms: u.time.map(millis),
    };
    RunGraph {
        scripts: graph.scripts.iter().map(script).collect(),
        targets: graph.targets.iter().map(target).collect(),
        units: units.iter().map(unit).collect(),
        folder_wait_ms: graph.folder_wait.map(millis),
        builds: (graph.builds.as_ref()).map(|builds| builds.iter().map(build).collect()),
    }
}

fn build(b: &kept::SharedBuild) -> SharedBuild {
    let user = |(target, waited): &(String, std::time::Duration)| BuildUser {
        target: target.clone(),
        waited_ms: millis(*waited),
    };
    SharedBuild {
        made_by: b.maker.clone(),
        packages: b.packages.clone(),
        status: b.status.clone(),
        start_ms: millis(b.start),
        wall_ms: millis(b.wall),
        cpu_ms: b.cpu.map(millis),
        users: b.users.iter().map(user).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn every_recorded_word_comes_through_and_what_nobody_knows_stays_unknown() {
        let ms = Duration::from_millis;
        let graph = kept::Graph {
            scripts: vec![kept::StepCost {
                kind: "test".into(),
                step: "gen".into(),
                status: "failed".into(),
                start: None,
                wall: ms(3_000),
                start_wait: Some(ms(20)),
            }],
            targets: vec![kept::Needs {
                kind: "lint".into(),
                target: "own".into(),
                scripts: None,
                first_red: Some(ms(7)),
            }],
            folder_wait: Some(ms(900)),
            builds: Some(vec![kept::SharedBuild {
                maker: "one".into(),
                status: "passed".into(),
                packages: vec!["api".into()],
                start: ms(3_000),
                wall: ms(16_000),
                cpu: None,
                users: vec![("two".into(), ms(14_000))],
            }]),
        };
        let units = [kept::UnitCost {
            step: "lint".into(),
            unit: "clippy".into(),
            status: "passed".into(),
            reused: true,
            time: Some(ms(10_000)),
            why_ran: None,
        }];
        let said = serde_json::to_value(of(&graph, &units)).expect("JSON");
        assert_eq!(
            said,
            serde_json::json!({
                "scripts": [{
                    "kind": "test", "name": "gen", "status": "failed",
                    "wall_ms": 3_000, "waited_ms": 20,
                }],
                "targets": [{"kind": "lint", "target": "own", "first_red_ms": 7}],
                "units": [{
                    "kind": "lint", "name": "clippy", "status": "passed", "reused": true,
                    "wall_ms": 10_000,
                }],
                "folder_wait_ms": 900,
                "builds": [{
                    "made_by": "one", "packages": ["api"], "status": "passed",
                    "start_ms": 3_000, "wall_ms": 16_000,
                    "users": [{"target": "two", "waited_ms": 14_000}],
                }],
            })
        );
    }
}
