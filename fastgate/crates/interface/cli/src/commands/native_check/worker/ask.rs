//! What a run of checks asks the queue for, made from what its tools take.

use fastgate_lint::tools::{Takes, takes};
use fastgate_queue::Queue;
use fastgate_schedule::{Ask, Request, model::Growth};
use fastgate_workspace::check::Unit;

/// The threads and the memory that the checks of `units` ask for. The run starts with the memory of
/// the check that takes most, so it waits for no more than that.
pub(super) fn first(queue: &Queue, units: &[&Unit]) -> fastgate_diag::Result<Ask> {
    let bytes = largest(units);
    let bytes = match queue.child_memory_budget() {
        Some(_) => bytes,
        None => queue.fixture_memory("FG_TEST_NATIVE_MEMORY_MIB", bytes),
    };
    let memory = queue.cold_memory_for_run(bytes)?;
    let threads = match queue.child_thread_share() {
        Some(share) => nested(units, share),
        None => standalone(units),
    };
    Ok(Ask::resources(threads, memory))
}

/// Lets a run of several checks have the memory to run them side by side, where that is free. A run
/// that was given a size of its own, such as a child of another run, keeps it.
pub(super) fn grows(
    queue: &Queue,
    request: &mut Request,
    units: &[&Unit],
) -> fastgate_diag::Result<()> {
    let own = queue.child_memory_budget().is_none() && request.ask.memory == largest(units);
    if own && let Some(growth) = growth(units, queue.growth_memory(request)?) {
        request.ask.grow = Some(growth);
    }
    Ok(())
}

fn largest(units: &[&Unit]) -> u64 {
    let bytes = all(units).map(|takes| takes.bytes);
    bytes.max().unwrap_or(1 << 30)
}

fn all(units: &[&Unit]) -> impl Iterator<Item = Takes> {
    units.iter().map(|unit| takes(unit.tool))
}

/// The memory for each thread with which the checks that take few threads fill the run, up to
/// `most` and to what all of them take. `None` when one at a time is all that the threads allow.
fn growth(units: &[&Unit], most: u64) -> Option<Growth> {
    let together = all(units).fold(0_u64, |sum, takes| sum.saturating_add(takes.bytes));
    let shares = all(units).filter(|takes| takes.share < u32::MAX);
    let per_thread = shares
        .map(|takes| takes.bytes.div_ceil(u64::from(takes.share)))
        .max()?;
    (units.len() > 1).then(|| Growth {
        per_thread,
        most: most.min(together),
        ..Growth::default()
    })
}

/// The threads that a run of its own can use: those of all its checks.
fn standalone(units: &[&Unit]) -> u32 {
    let threads = all(units).fold(0_u32, |sum, takes| sum.saturating_add(takes.threads));
    threads.max(1)
}

/// The threads of a run inside another one, whose peers get as many as `share`. A child's grant stays
/// held through retirement. So it asks for no more than one of its checks takes, which leaves room
/// for peers even when it reaches admission before they do.
fn nested(units: &[&Unit], share: u32) -> u32 {
    let threads = all(units).map(|takes| match takes.share {
        // It can use additional threads for file work.
        u32::MAX => u32::MAX,
        own => own.min(share),
    });
    threads.max().unwrap_or(1).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_workspace::check::Tool;

    const GIB: u64 = 1 << 30;

    fn unit(tool: Tool, root: &str) -> Unit {
        Unit {
            name: tool.name().into(),
            tool,
            root: root.into(),
            paths: Vec::new(),
            launcher: Vec::new(),
            executable: None,
            version: String::new(),
            project_file: None,
            args: Vec::new(),
            clippy: Default::default(),
            incremental: false,
        }
    }

    #[test]
    fn nested_typescript_units_use_up_to_four_checkers_from_the_peer_share() {
        let typescript = unit(Tool::Tsc, "web");
        let another = unit(Tool::Tsc, "services");
        let python = unit(Tool::Mypy, "python");
        for (share, checkers) in [(0, 1), (1, 1), (2, 2), (3, 3), (4, 4), (8, 4)] {
            assert_eq!(nested(&[&typescript], share), checkers);
            assert_eq!(nested(&[&typescript, &another, &python], share), checkers);
        }
    }

    #[test]
    fn parallel_native_tools_can_use_the_available_parent_share() {
        for tool in [Tool::Oxlint, Tool::Oxfmt, Tool::Ruff, Tool::Rustfmt] {
            assert_eq!(nested(&[&unit(tool, "")], 1), u32::MAX);
        }
    }

    #[test]
    fn standalone_serial_checks_ask_for_one_thread_each() {
        let mypy = unit(Tool::Mypy, "");
        let fmt = unit(Tool::Rustfmt, "");
        assert_eq!(standalone(&[&mypy]), 1);
        assert_eq!(standalone(&[&mypy, &mypy]), 2);
        assert_eq!(standalone(&[&mypy, &fmt]), u32::MAX);
    }

    #[test]
    fn a_first_run_asks_for_the_memory_of_the_check_that_takes_most() {
        let (ruff, clippy, tsc) = (
            unit(Tool::Ruff, ""),
            unit(Tool::Clippy, ""),
            unit(Tool::Tsc, ""),
        );
        assert_eq!(largest(&[&ruff, &ruff]), GIB);
        assert_eq!(largest(&[&ruff, &clippy]), 4 * GIB);
        assert_eq!(largest(&[&tsc]), 4 * GIB);
    }

    #[test]
    fn several_type_checks_may_get_the_memory_to_run_side_by_side() {
        let (mypy, tsc) = (unit(Tool::Mypy, ""), unit(Tool::Tsc, ""));
        let (ruff, clippy) = (unit(Tool::Ruff, ""), unit(Tool::Clippy, ""));
        let gib = |units: &[&Unit]| {
            let growth = growth(units, 10 * GIB)?;
            Some((growth.per_thread / GIB, growth.most / GIB))
        };
        assert_eq!(gib(&[&tsc, &tsc]), Some((1, 8)), "four threads for each");
        assert_eq!(gib(&[&mypy, &tsc]), Some((4, 8)));
        assert_eq!(
            gib(&[&mypy, &mypy, &mypy]),
            Some((4, 10)),
            "all it may have"
        );
        assert_eq!(gib(&[&mypy]), None, "one alone has its memory");
        assert_eq!(gib(&[&ruff, &clippy]), None, "each takes every thread");
    }
}
