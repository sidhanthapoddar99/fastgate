//! A comparison of writes across whole test runs with the same outcome.

use super::rows::{Suggestion, Wins};
use super::told::folder_of;
use crate::cx::Cx;
use crate::fmt;
use crate::pages::lists::facts::Fact;
use crate::pages::lists::{Goes, More};
use fastgate_analyze::WriteAdvice;

pub(super) fn one(cx: &Cx<'_>, row: &WriteAdvice) -> Suggestion {
    let project = &row.project;
    let target = &row.target;
    let outcome = &row.outcome;
    Suggestion {
        key: format!("improve:writes:{project}:{outcome}:{target}"),
        title: format!("{target}: compare writes on {outcome} runs"),
        name: row.message.clone(),
        project: Some(project.clone()),
        about: target.clone(),
        wins: Wins::Writes(row.potential_bytes),
        sure: None,
        open: true,
        state: None,
        aside: false,
        followed: None,
        ways: Default::default(),
        parts: Vec::new(),
        facts: vec![
            vec![
                Fact::new("Code", row.code),
                Fact::new("Project", cx.facts.names.project(project)),
                Fact::new("Check", target),
                Fact::new("Outcome", outcome),
            ],
            vec![
                Fact::new("Written", fmt::disk(row.written_bytes)),
                Fact::new("Lightest positive", fmt::disk(row.baseline_bytes)),
                Fact::new("If matched", fmt::disk(row.potential_bytes)),
                Fact::new("Counter", &row.counter),
            ],
        ],
        more: More::command(&row.next, folder_of(cx, project)),
        goes: Goes::Target {
            project: project.clone(),
            kind: "test".into(),
            target: target.clone(),
        },
    }
}
