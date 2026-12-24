//! Work distribution across cases and units.

use super::*;

/// A five-second case is large enough to justify changing how its test work is split.
const LONG_POLE_MIN_MS: u64 = 5_000;
/// A case below half the measured target wall time cannot explain most of its duration.
const LONG_POLE_MIN_WALL_SHARE_BP: u64 = 5_000;
/// A 15% lead over both the next case and the peer-work floor keeps ties out of this estimate.
const LONG_POLE_PEER_MAX_BP: u64 = 8_500;
/// The slowest two percent are few enough to investigate individually in a large suite.
const TAIL_SIZE_DIVISOR: usize = 50;
/// Thirty percent of case work from that tiny set is a useful and unusual skew.
const TAIL_MIN_SHARE_BP: u64 = 3_000;
/// A module using one tenth of the suite is large enough to pay for a separate lane.
const CONCENTRATION_MIN_SHARE_BP: u64 = 1_000;
/// Keep trivial groups out even if their suite is very small.
const CONCENTRATION_MIN_MS: u64 = 2_000;
/// One lane running for at least 70% of elapsed gate time can bound completion.
const IMBALANCE_MIN_GATE_SHARE_BP: u64 = 7_000;
/// Exclude peers that are close enough to make fixing the leading lane ineffective.
const IMBALANCE_MAX_PEER_SHARE_BP: u64 = 6_000;
/// A one-second separation keeps scheduler startup noise out of the result.
const IMBALANCE_MIN_GAP_MS: u64 = 1_000;

/// The evidence of a long test: its time, and what its target needs for the others.
pub(super) const MEDIAN: &str = "median_ms";
pub(super) const PEER_FLOOR: &str = "peer_floor_ms";

type TimedCases<'a> = Vec<(&'a Case, u64)>;

pub(super) fn detect(target: &Target, found: &mut Vec<Insight>) {
    let mut cases: TimedCases<'_> = target
        .cases
        .iter()
        .filter_map(|case| median(latest(&case.timings_ms)).map(|ms| (case, ms)))
        .collect();
    cases.sort_unstable_by(|(a, a_ms), (b, b_ms)| b_ms.cmp(a_ms).then(a.name.cmp(&b.name)));
    let total = sum(cases.iter().map(|(_, ms)| *ms));
    found.extend(long_pole(target, &cases, total));
    found.extend(long_tail(target, &cases, total));
    found.extend(concentration(target, &cases, total));
}

fn long_pole(target: &Target, cases: &[(&Case, u64)], total: u64) -> Option<Insight> {
    if let Some(known) = last::known(target) {
        return last::detect(target, &known);
    }
    let width = u64::from(target.width.filter(|width| *width > 0)?);
    let wall = median(latest(&target.wall_ms));
    if let Some(leading) = pole(cases, total, width)
        && let Some(share) = measured_share(leading.case_ms, wall)
    {
        return Some(pole_insight(
            target,
            leading,
            width,
            PoleScope::Target(share),
        ));
    }
    // A program is already a named test executable and is an actionable split candidate.
    let mut programs: BTreeMap<&str, TimedCases<'_>> = BTreeMap::new();
    for &(case, ms) in cases {
        if let Some(name) = case.program.as_deref() {
            programs.entry(name).or_default().push((case, ms));
        }
    }
    programs
        .into_iter()
        .filter_map(|(program, cases)| {
            let total = sum(cases.iter().map(|(_, ms)| *ms));
            pole(&cases, total, width).map(|p| (program, p))
        })
        .max_by_key(|(_, leading)| leading.case_ms)
        .map(|(program, leading)| pole_insight(target, leading, width, PoleScope::Program(program)))
}

struct Pole<'a> {
    case: &'a Case,
    case_ms: u64,
    peer_floor_ms: u64,
}

fn pole<'a>(cases: &[(&'a Case, u64)], total: u64, width: u64) -> Option<Pole<'a>> {
    let &(case, case_ms) = cases.first()?;
    if case_ms < LONG_POLE_MIN_MS {
        return None;
    }
    let peers = total.saturating_sub(case_ms).div_ceil(width);
    let second = cases.get(1).map_or(0, |(_, ms)| *ms);
    let peer_floor_ms = peers.max(second);
    (basis_points(peer_floor_ms, case_ms)? <= LONG_POLE_PEER_MAX_BP).then_some(Pole {
        case,
        case_ms,
        peer_floor_ms,
    })
}

#[derive(Clone, Copy)]
enum PoleScope<'a> {
    /// Fraction of the observed target wall, in basis points.
    Target(u64),
    /// A case-work estimate for a known Rust executable within the target.
    Program(&'a str),
}

fn measured_share(case_ms: u64, wall_ms: Option<u64>) -> Option<u64> {
    let wall_ms = wall_ms?;
    let share = basis_points(case_ms, wall_ms)?;
    (case_ms <= wall_ms && share >= LONG_POLE_MIN_WALL_SHARE_BP).then_some(share)
}

impl PoleScope<'_> {
    fn description(self, ms: u64, width: u64) -> String {
        let duration = seconds(ms);
        match self {
            Self::Target(share) => format!(
                "Its {duration} median accounts for {} of the measured target wall time at width {width}.",
                percent(share),
            ),
            Self::Program(name) => format!(
                "Its {duration} median sets the estimated minimum for the executable {} at width {width}.",
                printable(name),
            ),
        }
    }
}

fn pole_insight(target: &Target, pole: Pole<'_>, width: u64, scope: PoleScope<'_>) -> Insight {
    let mut insight = Insight::new(
        LONG_POLE,
        target.unit(),
        Some(&pole.case.name),
        [
            (MEDIAN, pole.case_ms),
            (PEER_FLOOR, pole.peer_floor_ms),
            ("width", width),
            (
                "program_scope",
                u64::from(matches!(scope, PoleScope::Program(_))),
            ),
        ],
        pole.case_ms,
        format!(
            "Split {}. {}",
            printable(&pole.case.name),
            scope.description(pole.case_ms, width)
        ),
    );
    if let PoleScope::Target(share) = scope {
        insight.evidence.insert("wall_share_bp".into(), share);
    }
    insight
        .evidence
        .extend(median(latest(&target.wall_ms)).map(|ms| ("target_median_wall_ms".into(), ms)));
    insight
}

fn long_tail(target: &Target, cases: &[(&Case, u64)], total: u64) -> Option<Insight> {
    if cases.len() < 4 {
        return None;
    }
    let tail = cases.len().div_ceil(TAIL_SIZE_DIVISOR);
    let case_ms = sum(cases[..tail].iter().map(|(_, ms)| *ms));
    let share = basis_points(case_ms, total)?;
    (share >= TAIL_MIN_SHARE_BP).then(|| Insight::new(
        LONG_TAIL, target.unit(), None,
        [("tail_cases", count(tail)), ("cases", count(cases.len())),
         ("tail_case_ms", case_ms), ("total_case_ms", total), ("share_bp", share)],
        share,
        match tail {
            1 => format!(
                "Review the slowest case in {}. It accounts for {} of measured case time. Split it or move it to a separate target.",
                printable(&target.name), percent(share),
            ),
            _ => format!(
                "Review the {} slowest cases in {}. They account for {} of measured case time. Split the slow tests or move them to a separate target.",
                tail, printable(&target.name), percent(share),
            ),
        },
    ))
}

#[derive(Default)]
struct Group {
    ms: u64,
    cases: u64,
}

impl Group {
    fn add(&mut self, ms: u64) {
        self.ms = self.ms.saturating_add(ms);
        self.cases += 1;
    }
}

fn concentration(target: &Target, cases: &[(&Case, u64)], total: u64) -> Vec<Insight> {
    let mut modules = BTreeMap::<String, Group>::new();
    let mut integration = Group::default();
    for (case, ms) in cases {
        if let Some(module) = module(case) {
            modules.entry(module).or_default().add(*ms);
        }
        if case.program.as_deref().is_some_and(integration_program) {
            integration.add(*ms);
        }
    }
    let module = modules
        .into_iter()
        .filter(|(_, g)| g.cases > 1)
        .max_by_key(|(_, group)| group.ms);
    module
        .into_iter()
        .chain([("integration programs".into(), integration)])
        .filter_map(|(name, group)| concentration_insight(target, &name, group, total))
        .collect()
}

/// Rust IDs use the bare Cargo target name after the package for integration tests.
fn integration_program(id: &str) -> bool {
    id.split_once("::").is_some_and(|(_, target)| {
        !target.is_empty() && !target.contains('/') && target != "doctest"
    })
}

fn concentration_insight(target: &Target, name: &str, group: Group, total: u64) -> Option<Insight> {
    let share = basis_points(group.ms, total)?;
    (group.cases > 1 && group.ms >= CONCENTRATION_MIN_MS && share >= CONCENTRATION_MIN_SHARE_BP)
        .then(|| Insight::new(
            CONCENTRATION, target.unit(), Some(name),
            [("group_cases", group.cases), ("group_case_ms", group.ms),
             ("total_case_ms", total), ("share_bp", share)],
            share,
            format!(
                "Move {} into a separate target that can run in parallel. It accounts for {} of measured case time in {}.",
                printable(name), percent(share), printable(&target.name),
            ),
        ))
}

fn module(case: &Case) -> Option<String> {
    let name = case
        .program
        .as_deref()
        .and_then(|bin| case.name.strip_prefix(bin))
        .and_then(|name| name.strip_prefix(' '))
        .unwrap_or(&case.name);
    let (namespace, _) = name.rsplit_once("::")?;
    let namespace = namespace
        .match_indices("::")
        .nth(1)
        .map_or(namespace, |(end, _)| &namespace[..end]);
    Some(
        case.program
            .as_deref()
            .map_or_else(|| namespace.into(), |bin| format!("{bin} {namespace}")),
    )
}

pub(super) fn imbalance(gates: &[Gate]) -> Option<Insight> {
    let gate = gates.first()?;
    let (name, longest) = gate.targets.iter().max_by_key(|(_, ms)| *ms)?;
    let second = gate
        .targets
        .iter()
        .filter(|(n, _)| n != name)
        .map(|(_, ms)| *ms)
        .max()?;
    let gate_share = basis_points(*longest, gate.wall_ms)?;
    let peer_share = basis_points(second, *longest)?;
    if *longest > gate.wall_ms
        || gate_share < IMBALANCE_MIN_GATE_SHARE_BP
        || peer_share > IMBALANCE_MAX_PEER_SHARE_BP
        || longest.saturating_sub(second) < IMBALANCE_MIN_GAP_MS
    {
        return None;
    }
    Some(Insight::new(
        IMBALANCE,
        (name, UnitKind::Gate),
        None,
        [
            ("unit_ms", *longest),
            ("next_unit_ms", second),
            ("gate_ms", gate.wall_ms),
            ("share_bp", gate_share),
        ],
        gate_share,
        format!(
            "Split {} into parallel targets. It ran for {} of the {} gate while its longest peer took {}.",
            printable(name),
            seconds(*longest),
            seconds(gate.wall_ms),
            seconds(second),
        ),
    ))
}
