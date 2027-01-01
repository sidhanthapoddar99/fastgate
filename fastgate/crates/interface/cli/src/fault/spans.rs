//! Times of a command in milliseconds since its own clock began, and what they cover together.

use fastgate_base::trace::StageSpan;

pub(super) type Span = (f64, f64);

/// The time of `stage` in a command of `whole_ms`, whose clock began at `lead_ms` on the one of the
/// stages.
pub(super) fn of_stage(stage: &StageSpan, (lead_ms, whole_ms): (f64, f64)) -> Span {
    let at = |ms: f64| (ms - lead_ms).clamp(0.0, whole_ms);
    (at(stage.start_ms), at(stage.end_ms))
}

/// The same moments as spans in their order, none of which touches the next.
pub(super) fn joined(mut spans: Vec<Span>) -> Vec<Span> {
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut all: Vec<Span> = Vec::new();
    for (from, to) in spans {
        match all.last_mut() {
            Some(last) if from <= last.1 => last.1 = last.1.max(to),
            _ => all.push((from, to)),
        }
    }
    all
}

pub(super) fn length(spans: &[Span]) -> f64 {
    spans.iter().map(|(from, to)| to - from).sum()
}

/// How long both went on at once. Each is [`joined`].
pub(super) fn shared(one: &[Span], two: &[Span]) -> f64 {
    let (mut a, mut b, mut ms) = (0, 0, 0.0);
    while let (Some(x), Some(y)) = (one.get(a), two.get(b)) {
        ms += (x.1.min(y.1) - x.0.max(y.0)).max(0.0);
        if x.1 < y.1 {
            a += 1;
        } else {
            b += 1;
        }
    }
    ms
}
