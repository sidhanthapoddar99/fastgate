//! The share of the machine that a running run has, in words: how many threads, such as tests, it
//! may start at once, and what set the initial width.

use crate::fmt;
use fastgate_status::{QueueView, Running};
use std::cmp::Ordering;

/// `8 threads at once, of the 24 for all runs. Other runs hold the rest.`
pub(super) fn says(q: &QueueView, r: &Running) -> String {
    let more = [reason(q, r), passes(r)];
    let mut said = of_all(q, r);
    for text in more.into_iter().flatten() {
        said.push(' ');
        said.push_str(text);
    }
    said
}

fn of_all(q: &QueueView, r: &Running) -> String {
    let (own, all) = (r.threads, q.budget.threads);
    let at_once = format!("{} at once", fmt::count(own.into(), "thread", "threads"));
    if !r.charged {
        return format!("{at_once}, from the share of the run that it is part of.");
    }
    match own.cmp(&all) {
        Ordering::Less => format!("{at_once}, of the {all} for all runs."),
        Ordering::Equal => format!("{at_once}, all that runs may use."),
        Ordering::Greater => format!(
            "{at_once}, {} of them on loan while no other run needs them.",
            own - all
        ),
    }
}

/// An older run records no reason. Say only what can be seen now.
fn reason<'a>(q: &QueueView, r: &'a Running) -> Option<&'a str> {
    if !r.charged {
        return None;
    }
    if r.start_reason.is_some() || r.threads >= q.budget.threads {
        return r.start_reason.as_deref();
    }
    if r.threads_max.is_some_and(|most| r.threads >= most) {
        return Some("It asked for no more.");
    }
    let others = q.running.iter().filter(|o| o.charged && o.run != r.run);
    let held: u32 = others.map(|o| o.threads).sum();
    (held.saturating_add(r.threads) >= q.budget.threads).then_some("Other runs hold the rest.")
}

/// Why it keeps more cores busy than its share, as the two numbers are shown.
fn passes(r: &Running) -> Option<&'static str> {
    let shown = (r.cpu_threads? * 10.0).round();
    (shown > f64::from(r.threads) * 10.0)
        .then_some("Its tests can start programs of their own, so it uses more now.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::story;
    use fastgate_status::Part;

    /// A queue for 24 threads with one run of `threads`, which asked for `most`, beside another.
    fn queue(threads: u32, most: Option<u32>, beside: u32) -> QueueView {
        let Part::Read(mut q) = story().queue else {
            panic!("the story has its queue");
        };
        q.budget.threads = 24;
        q.running.truncate(2);
        (q.running[0].threads, q.running[0].threads_max) = (threads, most);
        q.running[0].start_reason = None;
        q.running[0].cpu_threads = Some(1.0);
        q.running[1].threads = beside;
        q
    }

    #[test]
    fn start_reason_survives_growth_and_an_older_grant_does_not_guess() {
        let q = queue(8, Some(24), 4);
        let row = &q.running[0];
        let mut data = serde_json::to_value(row).unwrap();
        let reason = "Started on 3 threads with 6.0 GiB for its tests, 2.0 GiB per thread.";
        data["start_reason"] = reason.into();
        let grown = serde_json::from_value(data).unwrap();
        let text = says(&q, &grown);
        assert!(
            text.contains("8 threads at once") && text.contains(reason),
            "{text}"
        );
        assert_eq!(says(&q, row), of_all(&q, row));
    }

    #[test]
    fn a_smaller_share_says_why_it_is_no_larger() {
        let says = |threads, most, beside| {
            let q = queue(threads, most, beside);
            says(&q, &q.running[0])
        };
        let of = "8 threads at once, of the 24 for all runs.";
        assert_eq!(
            says(8, Some(24), 16),
            format!("{of} Other runs hold the rest.")
        );
        assert_eq!(says(8, Some(8), 16), format!("{of} It asked for no more."));
        assert_eq!(says(8, Some(24), 4), of);
        assert_eq!(says(8, None, 4), of, "nothing says why");
    }

    #[test]
    fn a_run_that_has_all_there_is_or_more_needs_no_reason() {
        let q = queue(24, Some(32), 0);
        let all = "24 threads at once, all that runs may use.";
        assert_eq!(says(&q, &q.running[0]), all);
        let q = queue(32, Some(32), 0);
        let lent = "32 threads at once, 8 of them on loan while no other run needs them.";
        assert_eq!(says(&q, &q.running[0]), lent);
    }

    #[test]
    fn a_run_inside_another_has_its_threads_from_that_one() {
        let mut q = queue(4, Some(24), 20);
        q.running[0].charged = false;
        let from = "4 threads at once, from the share of the run that it is part of.";
        assert_eq!(says(&q, &q.running[0]), from);
    }

    #[test]
    fn a_run_that_uses_more_than_its_share_says_that_it_is_no_limit() {
        let mut q = queue(8, Some(8), 16);
        let no_limit = |q: &QueueView| says(q, &q.running[0]).contains("uses more now");
        q.running[0].cpu_threads = Some(8.8);
        assert!(no_limit(&q));
        // Both numbers read `8`.
        q.running[0].cpu_threads = Some(8.04);
        assert!(!no_limit(&q));
    }
}
