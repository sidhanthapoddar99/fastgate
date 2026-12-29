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
    let mut measured = vec![
        Fact::new("Written", fmt::disk(row.written_bytes)),
        Fact::new("Median", fmt::disk(row.median_bytes)),
        Fact::new("Counter", &row.counter),
    ];
    let wins = if row.potential_bytes == 0 {
        Wins::Unknown(fastgate_analyze::NoTime::Unknown)
    } else {
        measured.push(Fact::new(
            if row.pass_median_bytes.is_some() {
                "Median pass"
            } else {
                "Lightest positive"
            },
            fmt::disk(row.baseline_bytes),
        ));
        measured.push(Fact::new("If matched", fmt::disk(row.potential_bytes)));
        Wins::Writes(row.potential_bytes)
    };
    Suggestion {
        key: format!("improve:writes:{project}:{outcome}:{target}"),
        title: format!("{target}: compare writes on {outcome} runs"),
        name: row.message.clone(),
        project: Some(project.clone()),
        about: target.clone(),
        wins,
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
            measured,
        ],
        more: More::command(&row.next, folder_of(cx, project)),
        goes: Goes::Target {
            project: project.clone(),
            kind: "test".into(),
            target: target.clone(),
        },
    }
}

pub(super) fn programs(cx: &Cx<'_>, row: &fastgate_analyze::RebuildAdvice) -> Suggestion {
    let package = &row.package;
    let project = &row.project;
    let programs: Vec<_> = row
        .programs
        .iter()
        .map(|p| Fact::new(&p.name, fmt::disk(p.total_bytes)))
        .collect();
    let name = format!(
        "{package}: {} edits rebuilt the same test programs",
        row.edits
    );
    Suggestion {
        key: format!(
            "improve:builds:{project}:{package}:{:?}",
            row.programs.iter().map(|p| &p.name).collect::<Vec<_>>()
        ),
        title: name,
        name: row.message.clone(),
        project: Some(project.clone()),
        about: package.clone(),
        wins: Wins::Writes(row.ceiling_bytes),
        sure: Some(fastgate_analyze::Sure::AtMost),
        open: true,
        state: None,
        aside: false,
        followed: None,
        ways: Default::default(),
        parts: Vec::new(),
        facts: vec![
            vec![
                Fact::new("Code", row.code),
                Fact::new("Package", package),
                Fact::new("Average per edit", fmt::disk(row.average_bytes)),
                Fact::new("Program sizes", fmt::disk(row.ceiling_bytes)),
            ],
            programs,
        ],
        more: More::command(&row.next, folder_of(cx, project)),
        goes: Goes::Nowhere,
    }
}

pub(super) fn miss(cx: &Cx<'_>, row: &fastgate_analyze::MissAdvice) -> Suggestion {
    let project = &row.project;
    let target = &row.target;
    let name = row.first_name.as_deref().unwrap_or(&row.input);
    Suggestion {
        key: format!(
            "improve:misses:{project}:{}:{target}:{}:{name}",
            row.kind, row.input
        ),
        title: format!(
            "{target}: check why {name} changed on {} misses",
            row.misses
        ),
        name: row.message.clone(),
        project: Some(project.clone()),
        about: target.clone(),
        wins: Wins::Unknown(fastgate_analyze::NoTime::Unknown),
        sure: None,
        open: true,
        state: None,
        aside: false,
        followed: None,
        ways: Default::default(),
        parts: Vec::new(),
        facts: vec![vec![
            Fact::new("Code", row.code),
            Fact::new("Project", cx.facts.names.project(project)),
            Fact::new("Check", target),
            Fact::new("Input", &row.input),
            Fact::new("Check time", fmt::took(row.check_ms)),
        ]],
        more: More::command(&row.next, folder_of(cx, project)),
        goes: Goes::Target {
            project: project.clone(),
            kind: row.kind.clone(),
            target: target.clone(),
        },
    }
}
