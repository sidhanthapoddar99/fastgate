//! Tests whose setup costs more than the tests. Only a runner that tells the two apart says it.

use super::*;

/// Fewer full runs can be the first ones after a change of the setup.
const MIN_RUNS: usize = 5;
/// Less than two seconds of a run is not worth a change of the setup.
const MIN_SAVED_MS: u64 = 2_000;

/// Evidence: the most that one run of the target wins.
pub(super) const MOST: &str = "most_saved_ms";

pub(super) fn detect(target: &Target) -> Option<Insight> {
    let known: Vec<_> = target
        .latest()
        .filter_map(|run| Some((run, run.tests.setup.as_ref()?)))
        .collect();
    if known.len() < MIN_RUNS {
        return None;
    }
    let of = |time: fn(&Setup) -> Duration| {
        let times: Vec<u64> = known.iter().map(|(_, s)| whole_ms(time(s))).collect();
        median(&times)
    };
    let (setup, tests) = of(|s| s.setup).zip(of(|s| s.tests))?;
    let share = basis_points(setup, setup.saturating_add(tests))?;
    // Tests run side by side, so the target ends earlier only by the same share of its own time.
    let own = median(latest(&target.own.most_ms))?;
    let saved = basis_points_of(share, own);
    if setup <= tests || saved < MIN_SAVED_MS {
        return None;
    }
    let most = known.iter().find_map(|(_, setup)| setup.most.as_ref());
    let first = match most {
        Some(most) => format!(
            "Cut the setup of {}, most of all {}",
            printable(&target.name),
            printable(&most.name)
        ),
        None => format!("Cut the setup of {}", printable(&target.name)),
    };
    let mut message = format!(
        "{first}. In {} its tests took {} and their setup {}, added up over all tests.",
        over(known.iter().map(|(run, _)| *run)),
        duration(tests),
        duration(setup),
    );
    let mut evidence = vec![
        (MOST, saved),
        ("setup_ms", setup),
        ("tests_ms", tests),
        ("runs", count(known.len())),
    ];
    if let Some(most) = most {
        let took = whole_ms(most.took);
        message.push_str(&format!(
            " Of the newest run's setup, {} took {} and happened {}.",
            printable(&most.name),
            duration(took),
            match most.times {
                1 => "once".to_owned(),
                times => format!("{times} times"),
            },
        ));
        evidence.extend([("most_ms", took), ("most_times", u64::from(most.times))]);
    }
    let mut found = Insight::new(SETUP, target.unit(), None, [], saved, message);
    found.evidence.extend(
        evidence
            .into_iter()
            .map(|(name, value)| (name.into(), value)),
    );
    Some(found)
}
