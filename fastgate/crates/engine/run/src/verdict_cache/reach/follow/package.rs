//! The outer task ends at the separator. Its operands are arguments
//! of the selected command, where they can name another task.
use super::super::source::Recipe;
use super::{Line, Origin, PACKAGES, Reader, argv, base};
use std::collections::BTreeMap;

impl Reader<'_> {
    pub(super) fn package_tasks(
        &mut self,
        parent: &Line,
        line: &Line,
        scripts: &BTreeMap<String, Recipe>,
    ) {
        let (mut tasks, forwarded) = select(parent);
        let dynamic = parent.origin == Origin::Call
            && tasks
                .iter()
                .any(|s| s.is_empty() || s.contains(['*', '?', '$']));
        // If the receiver is computed or unavailable, the original
        // conservative task candidates are the only remaining evidence.
        if !forwarded.is_empty() && !resolved(scripts, &tasks) {
            tasks.extend(forwarded.iter().map(String::as_str));
        }
        if dynamic {
            self.uncertain(parent, 1);
        }
        for (name, script) in scripts {
            if !dynamic && !named(name, &tasks) {
                continue;
            }
            let mut task = Line {
                task: Some(name.clone()),
                ..line.clone()
            };
            let key = task.caller().expect("a script has a manifest");
            if parent.proof.is_none()
                && let Some(caller) = parent.caller()
            {
                self.callers.entry(key.clone()).or_default().insert(caller);
            }
            let tail = if tasks.contains(&name.as_str()) || name == "test" && tasks.contains(&"t") {
                forwarded
            } else {
                &[]
            };
            if self.first_with(key, &mut task, tail) {
                self.with_arguments(&task, script.calls(), tail);
            }
        }
    }
}
fn select(parent: &Line) -> (Vec<&str>, &[String]) {
    let args = argv::program(&parent.words);
    let direct = parent.origin != Origin::Source
        && args.first().is_some_and(|w| PACKAGES.contains(&base(w)));
    let forwarded = if direct {
        args.iter()
            .position(|w| w == "--")
            .map_or(&[][..], |i| &args[i + 1..])
    } else {
        &[]
    };
    let tasks = if parent.origin == Origin::Call {
        argv::tasks(&parent.words)
    } else {
        parent
            .words
            .iter()
            .take_while(|s| !direct || *s != "--")
            .map(String::as_str)
            .collect()
    };

    (tasks, forwarded)
}

fn resolved(scripts: &BTreeMap<String, Recipe>, tasks: &[&str]) -> bool {
    let mut found = false;
    for (name, script) in scripts {
        if !named(name, tasks) {
            continue;
        }
        let body = script.calls();
        if body.unknown
            || !body.computed.is_empty()
            || body.calls.is_empty()
            || body.calls.iter().any(|call| {
                let argv = argv::program(&call.words);
                !matches!(argv::action(argv), argv::Action::None)
                    || argv.first().is_none_or(|p| p.is_empty() || p.contains('/'))
            })
        {
            return false;
        }
        found = true;
    }
    found
}

fn named(name: &str, tasks: &[&str]) -> bool {
    let task = name
        .strip_prefix("pre")
        .or_else(|| name.strip_prefix("post"))
        .unwrap_or(name);
    tasks
        .iter()
        .any(|&word| word == name || word == task || task == "test" && word == "t")
}
