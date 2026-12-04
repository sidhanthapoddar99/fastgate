//! Resolve ordinary lookup routes on the grant's threads. Apply all questions in log order.

use super::{Act, Base, Question, Refusal, Role, Trail, Walker, changes, last_link};
use std::path::{Component, Path, PathBuf};

const WINDOW: usize = 512;
const MIN_PER_THREAD: usize = 32;

pub(super) fn walk_questions(
    walker: &mut Walker<'_, '_>,
    questions: &[Question],
    threads: usize,
) -> Result<(), Refusal> {
    let threads = threads.min(WINDOW / MIN_PER_THREAD);
    let mut start = 0;
    while start < questions.len() {
        let span = span(walker, questions, start, threads);
        if span.len() >= 2 * MIN_PER_THREAD {
            let live = &*walker.live;
            let settled = resolve(
                &questions[start..start + span.len()],
                &span,
                threads,
                |question, path| live.resolve_plain(path, last_link(question.follow)),
            );
            for (offset, trail) in settled.into_iter().enumerate() {
                apply(walker, questions, start + offset, trail)?;
            }
            start += span.len();
        } else {
            let end = start + span.len().max(1);
            for index in start..end {
                apply(walker, questions, index, None)?;
            }
            start = end;
        }
    }
    Ok(())
}

fn apply(
    walker: &mut Walker<'_, '_>,
    questions: &[Question],
    index: usize,
    trail: Option<Trail>,
) -> Result<(), Refusal> {
    let question = &questions[index];
    if !walker.go_cpu.is_resource_open(question.order) {
        walker.question_with(question, changes::role(questions, index), true, trail)?;
    }
    Ok(())
}

fn span(
    walker: &Walker<'_, '_>,
    questions: &[Question],
    start: usize,
    threads: usize,
) -> Vec<PathBuf> {
    if threads <= 1 || questions.len() - start < 2 * MIN_PER_THREAD {
        return Vec::new();
    }
    (start..questions.len().min(start + WINDOW))
        .map_while(|index| eligible(walker, questions, index))
        .collect()
}

fn eligible(walker: &Walker<'_, '_>, questions: &[Question], index: usize) -> Option<PathBuf> {
    let question = &questions[index];
    if !matches!(question.act, Act::Open | Act::Stat)
        || matches!(question.base, Base::Descriptor(_))
        || question.path.as_os_str().is_empty()
        || changes::role(questions, index) != Role::Asks
        || !question.outcome.is_ok()
        || walker.go_cpu.is_resource_open(question.order)
    {
        return None;
    }
    let path = changes::spelled(question);
    let roots = walker.collect.roots();
    (path.starts_with(roots.checkout())
        && !roots.in_artifacts(&path)
        && path
            .components()
            .all(|part| matches!(part, Component::RootDir | Component::Normal(_)))
        && super::check_names(&changes::names(question)).is_ok())
    .then_some(path)
}

fn resolve(
    questions: &[Question],
    paths: &[PathBuf],
    threads: usize,
    lookup: impl Fn(&Question, &Path) -> Option<Trail> + Sync,
) -> Vec<Option<Trail>> {
    let mut results: Vec<_> = (0..paths.len()).map(|_| None).collect();
    let threads = threads.min(paths.len() / MIN_PER_THREAD);
    let width = paths.len().div_ceil(threads);
    let fill = |results: &mut [Option<Trail>], questions: &[Question], paths: &[PathBuf]| {
        for ((result, question), path) in results.iter_mut().zip(questions).zip(paths) {
            *result = lookup(question, path);
        }
    };
    std::thread::scope(|scope| {
        let mut groups = results
            .chunks_mut(width)
            .zip(questions.chunks(width))
            .zip(paths.chunks(width));
        let first = groups.next().expect("a nonempty prefetch window");
        for ((results, questions), paths) in groups {
            // A denied thread leaves this chunk empty for the ordinary serial resolution.
            let _ = std::thread::Builder::new()
                .spawn_scoped(scope, move || fill(results, questions, paths));
        }
        let ((results, questions), paths) = first;
        fill(results, questions, paths);
    });
    results
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::{Ending, Spot};
    use fastgate_observe::{Follow, Outcome};
    use std::collections::HashSet;
    use std::sync::Mutex;

    #[test]
    fn ordinary_routes_are_resolved_on_multiple_threads_in_input_order() {
        let paths: Vec<_> = (0..128)
            .map(|index| PathBuf::from(format!("/file-{index}")))
            .collect();
        let questions: Vec<_> = paths
            .iter()
            .enumerate()
            .map(|(index, path)| Question {
                order: index as u64,
                pid: 1,
                call: "openat",
                act: Act::Open,
                base: Base::Root,
                path: path.clone(),
                follow: Follow::Follow,
                flags: "O_RDONLY".into(),
                outcome: Outcome::Ok,
                kernel: None,
            })
            .collect();
        let worker_ids = Mutex::new(HashSet::new());
        let resolved = resolve(&questions, &paths, 4, |question, path| {
            worker_ids
                .lock()
                .unwrap()
                .insert(std::thread::current().id());
            assert_eq!(question.path, path);
            Some(Trail {
                steps: vec![],
                end: Ending::Missing {
                    spot: Spot {
                        path: path.to_owned(),
                        anchor: 0,
                    },
                    errno: rustix::io::Errno::NOENT,
                },
            })
        });
        assert_eq!(worker_ids.into_inner().unwrap().len(), 4);
        for (trail, path) in resolved.into_iter().zip(paths) {
            assert_eq!(trail.unwrap().end.path(), path);
        }
    }
}
