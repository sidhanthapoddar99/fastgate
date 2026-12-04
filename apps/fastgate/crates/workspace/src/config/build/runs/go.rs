use super::{GoTest, RunKind};
use crate::config::{de::Sourced, keys::target::TargetDef};
use fastgate_diag::{Diagnostic, codes::config};

pub(super) fn kind(target: &Sourced<TargetDef>, faults: &mut Vec<Diagnostic>) -> RunKind {
    let mut packages = Vec::new();
    for package in &target.value.packages {
        let value = &package.value;
        if value.is_empty()
            || value.starts_with('-')
            || value.contains(char::is_whitespace)
            || value.contains(char::is_control)
        {
            faults.push(package.diagnostic(
                &config::BAD_VALUE,
                "a Go package pattern must be a nonempty package argument, such as `./...`",
            ));
        } else {
            packages.push(value.clone());
        }
    }
    if target.value.packages.is_empty() {
        packages.push("./...".into());
    }
    RunKind::Go(GoTest {
        packages,
        trimpath: target.value.trimpath.as_ref().map(|value| value.value),
        threads: target.value.threads.as_ref().map(|threads| threads.value),
    })
}
