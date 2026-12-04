//! Collect every live answer in A, then confirm its stamp in a separate, by-name pass B.

mod mount;
mod observation;

use super::BatchTiming;
use super::plan::{Plan, Question};
use fastgate_answer::{Coarse, Memo, Refused, Root, host_pseudo_question, stat_pass};
use fastgate_passes::Checkout;
use fastgate_tree::{Ask, Root as Class};
use fastgate_walk::Roots;
use std::path::Path;
use std::time::Instant;

use observation::ReadContext;
pub(super) use observation::{Failure, Observation};

pub(super) struct Mode {
    pub workers: usize,
    pub landing: bool,
    pub runtime_revisions: bool,
}

/// The two passes start from separately pinned roots. Using A's handles for B could certify a
/// directory that still exists at its old descriptor after the root path was replaced.
pub(super) fn validate(
    checkout: &Checkout,
    roots: &Roots,
    plan: &Plan,
    mode: Mode,
    memo: &Memo,
    timing: &mut BatchTiming,
) -> Vec<Result<Observation, Failure>> {
    let workers = mode.workers.clamp(
        1,
        std::thread::available_parallelism().map_or(1, |n| n.get()),
    );
    let started = Instant::now();
    let mut observed = (0..plan.labels())
        .map(|_| Err(Failure::Root))
        .collect::<Vec<_>>();
    let Ok(first_checkout) = pin(checkout, roots, &Class::Checkout) else {
        return observed;
    };
    let sampled = Coarse::now();
    let fresh = Memo::new();
    for (class, questions) in plan.groups() {
        let memo = if mode.landing && !matches!(class, Class::Checkout) {
            &fresh
        } else {
            memo
        };
        let read = ReadContext {
            sampled,
            memo,
            runtime_revisions: mode.runtime_revisions,
        };
        let _ = with_group(checkout, roots, class, &first_checkout, |root| {
            collect(root, questions, &mut observed, read, workers);
        });
    }
    timing.pass_a = started.elapsed();
    let started = Instant::now();
    confirm_groups(
        checkout,
        roots,
        plan,
        &mut observed,
        workers,
        &first_checkout,
    );
    timing.pass_b = started.elapsed();
    observed
}

fn confirm_groups(
    checkout: &Checkout,
    roots: &Roots,
    plan: &Plan,
    observed: &mut [Result<Observation, Failure>],
    workers: usize,
    first_checkout: &Root,
) {
    let current = pin(checkout, roots, &Class::Checkout)
        .ok()
        .filter(|root| root.stamp() == first_checkout.stamp());
    let Some(current) = current else {
        observed
            .iter_mut()
            .for_each(|found| *found = Err(Failure::Moved));
        return;
    };
    for (class, questions) in plan.groups() {
        let group = with_group(checkout, roots, class, &current, |root| {
            confirm(root, questions, observed, workers);
        });
        if let Err(why) = group {
            for q in questions {
                observed[q.index] = Err(why);
            }
        }
    }
}

fn with_group<T>(
    checkout: &Checkout,
    roots: &Roots,
    class: &Class,
    checkout_root: &Root,
    read: impl FnOnce(&Root) -> T,
) -> Result<T, Failure> {
    if matches!(class, Class::Checkout) {
        Ok(read(checkout_root))
    } else {
        pin(checkout, roots, class).map(|root| read(&root))
    }
}

fn pin(checkout: &Checkout, roots: &Roots, class: &Class) -> Result<Root, Failure> {
    let path = roots.place(class).ok_or(Failure::Root)?;
    let root = Root::pin(path)?;
    if root.file_system().is_pseudo() {
        return Err(Failure::Root);
    }
    if matches!(class, Class::Checkout) && !matches_checkout(checkout, &root) {
        return Err(Failure::Root);
    }
    Ok(root)
}

fn matches_checkout(checkout: &Checkout, root: &Root) -> bool {
    use rustix::fs::{major, minor};
    let dev = checkout.dev();
    checkout.path() == root.path()
        && checkout.ino() == root.stamp().inode()
        && (major(dev), minor(dev)) == root.stamp().device()
}

fn collect(
    root: &Root,
    questions: &[Question],
    target: &mut [Result<Observation, Failure>],
    read: ReadContext<'_>,
    workers: usize,
) {
    let initial = stat_ordinary(root, questions, workers);
    let chunk = questions.len().div_ceil(workers);
    if workers == 1 || questions.len() == 1 {
        target_values(
            target,
            questions,
            observations(root, questions, &initial, read),
        );
        return;
    }
    std::thread::scope(|scope| {
        let jobs: Vec<_> = questions
            .chunks(chunk)
            .zip(initial.chunks(chunk))
            .map(|(qs, stamps)| {
                (
                    qs,
                    scope.spawn(move || observations(root, qs, stamps, read)),
                )
            })
            .collect();
        for (qs, task) in jobs {
            let values = task
                .join()
                .unwrap_or_else(|why| std::panic::resume_unwind(why));
            target_values(target, qs, values);
        }
    });
}

fn target_values(
    target: &mut [Result<Observation, Failure>],
    questions: &[Question],
    values: Vec<Result<Observation, Failure>>,
) {
    for (question, value) in questions.iter().zip(values) {
        target[question.index] = value;
    }
}

fn observations(
    root: &Root,
    questions: &[Question],
    stamps: &[observation::Stat],
    read: ReadContext<'_>,
) -> Vec<Result<Observation, Failure>> {
    questions
        .iter()
        .zip(stamps)
        .map(|(question, &stat)| {
            if pseudo(root, question) {
                return Observation::read_host(&root.path().join(&question.path), question.ask);
            }
            let collect = |root: &Root, path: &Path, stat| {
                let mut observed =
                    Observation::read_with_memo(root, path, question.ask, stat, read)?;
                if question.plain_enter
                    && (question.ask.is_lease_ancestor_stat()
                        || question.ask.contains(Ask::DIRECTORY_ANCHOR))
                {
                    observed.keep_plain_enter(root, path, stat, read.sampled);
                }
                Ok(observed)
            };
            match stat {
                Err(Refused::Crossed) => mount::read(root, &question.path, collect),
                _ => collect(root, &question.path, stat),
            }
        })
        .collect()
}

fn confirm(
    root: &Root,
    questions: &[Question],
    target: &mut [Result<Observation, Failure>],
    workers: usize,
) {
    for (question, stat) in questions
        .iter()
        .zip(stat_ordinary(root, questions, workers))
    {
        let Ok(observed) = &mut target[question.index] else {
            continue;
        };
        let proof = if pseudo(root, question) {
            observed.confirm_host(&root.path().join(&question.path), question.ask)
        } else {
            match stat {
                Err(Refused::Crossed) => mount::read(root, &question.path, |root, path, stat| {
                    observed.confirm(root, path, question.ask, stat)
                }),
                _ => observed.confirm(root, &question.path, question.ask, stat),
            }
        };
        if let Err(why) = proof {
            target[question.index] = Err(why);
        }
    }
}

fn pseudo(root: &Root, question: &Question) -> bool {
    root.path() == Path::new("/")
        && (question.path.starts_with("proc") || question.path.starts_with("sys"))
        && host_pseudo_question(&root.path().join(&question.path), question.ask)
}

fn stat_ordinary(root: &Root, questions: &[Question], workers: usize) -> Vec<observation::Stat> {
    if root.path() != Path::new("/") {
        return stat_pass(root, questions, workers);
    }
    let ordinary: Vec<_> = questions
        .iter()
        .filter(|question| !pseudo(root, question))
        .collect();
    let mut stamps = stat_pass(root, &ordinary, workers).into_iter();
    questions
        .iter()
        .map(|question| {
            if pseudo(root, question) {
                Err(Refused::PseudoFilesystem)
            } else {
                stamps.next().expect("one result per ordinary question")
            }
        })
        .collect()
}
