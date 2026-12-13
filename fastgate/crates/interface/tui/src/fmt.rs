//! Numbers and times as people read them, and text cut to a width. A value that is not known is
//! [`UNKNOWN`], never 0.

use ratatui::style::Style;
use ratatui::text::Span;

/// What a value that could not be read shows.
pub(crate) const UNKNOWN: &str = "unknown";

/// How long something took: `850ms`, `4.2s`, `58s`, `2m 41s`, `6h 40m`.
pub(crate) fn took(ms: u64) -> String {
    let s = ms / 1000;
    match ms {
        0..1_000 => format!("{ms}ms"),
        1_000..10_000 if ms % 1_000 >= 100 => format!("{s}.{}s", ms % 1_000 / 100),
        1_000..60_000 => format!("{s}s"),
        60_000..3_600_000 => format!("{}m {:02}s", s / 60, s % 60),
        _ => format!("{}h {:02}m", number(s / 3600), s % 3600 / 60),
    }
}

/// With a comma between thousands: `1,402`.
pub(crate) fn number(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, d) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(d);
    }
    out
}

/// Bytes on a disk with their unit: `212 MB`, `182 GB`, `63.1 TB`. GB go up to 9,999, so a
/// week's writes keep the unit of a day's.
pub(crate) fn disk(bytes: u64) -> String {
    const KB: u64 = 1_000;
    const MB: u64 = KB * KB;
    const GB: u64 = KB * MB;
    const TB10: u64 = 10_000 * GB;
    match bytes {
        0 => "0 GB".into(),
        1..KB => format!("{bytes} B"),
        KB..MB => format!("{} kB", bytes / KB),
        MB..GB => format!("{} MB", bytes / MB),
        GB..TB10 => format!("{} GB", scaled(bytes, GB)),
        _ => format!("{} TB", scaled(bytes, GB * KB)),
    }
}

/// `unit`s with one decimal under 100, and none from there on or when it would be a 0 of ten or
/// more. Rounded down: a number can stand after `at least` or before `+`, and the same bytes must
/// read the same everywhere.
fn scaled(n: u64, unit: u64) -> String {
    let tenths = (u128::from(n) * 10 / u128::from(unit)) as u64;
    match (n, tenths) {
        (0, _) => "0".into(),
        (_, 0) => "<0.1".into(),
        (_, 1..1_000) if tenths < 100 || !tenths.is_multiple_of(10) => {
            format!("{}.{}", tenths / 10, tenths % 10)
        }
        _ => number(tenths / 10),
    }
}

/// The tenths of a number, rounded down. The last bits of a fraction do not count: 22.7 times ten
/// can be a hair under 227.
pub(crate) fn tenths(n: f64) -> f64 {
    (n * 10.0 + 1e-6).floor() / 10.0
}

/// Memory, as Linux counts it: `11.2 GiB`, and MiB under a tenth of one. Rounded down, because it
/// can stand after `at least`.
pub(crate) fn gib(bytes: u64) -> String {
    let gib = bytes as f64 / f64::from(1u32 << 30);
    if bytes > 0 && gib < 0.1 {
        return format!("{} MiB", (bytes >> 20).max(1));
    }
    format!("{:.1} GiB", tenths(gib))
}

/// Threads: `9.4`.
pub(crate) fn threads(n: f64) -> String {
    format!("{n:.1}")
}

/// A share: `30%`, and `<1%` for what is there but small. `None` when there is no whole. Only all
/// of it is `100%`.
pub(crate) fn percent(part: u64, whole: u64) -> Option<String> {
    if whole == 0 {
        return None;
    }
    let pct = part as f64 / whole as f64 * 100.0;
    Some(match () {
        () if part == 0 => "0%".into(),
        () if pct < 1.0 => "<1%".into(),
        () if part < whole && pct > 99.0 => "99%".into(),
        () => format!("{pct:.0}%"),
    })
}

/// The same for a part that is a floor: rounded down from 1 % on.
pub(crate) fn percent_least(part: u64, whole: u64) -> Option<String> {
    let down = (u128::from(part) * 100).checked_div(u128::from(whole))?;
    if down == 0 {
        return percent(part, whole);
    }
    Some(format!("{down}%"))
}

/// `total` split over the parts in proportion, by the largest remainder. An earlier part wins a
/// tie, so equal input gives equal output.
pub(crate) fn share_out(parts: &[u64], total: u64) -> Vec<u64> {
    let whole: u128 = parts.iter().map(|p| u128::from(*p)).sum();
    if whole == 0 {
        return vec![0; parts.len()];
    }
    let exact = |p: u64| u128::from(p) * u128::from(total);
    let mut out: Vec<u64> = parts
        .iter()
        .map(|p| u64::try_from(exact(*p) / whole).unwrap_or(total))
        .collect();
    let mut order: Vec<usize> = (0..parts.len()).collect();
    order.sort_by_key(|i| std::cmp::Reverse(exact(parts[*i]) % whole));
    let left = total.saturating_sub(out.iter().sum());
    for i in order.into_iter().take(usize::try_from(left).unwrap_or(0)) {
        out[i] += 1;
    }
    out
}

/// `11.2 of 24.0 GiB`: the unit once, when both have it.
pub(crate) fn gib_of(part: u64, whole: u64) -> String {
    let (part, whole) = (gib(part), gib(whole));
    let unit = |text: &str| text.rsplit_once(' ').map(|(_, unit)| unit.to_owned());
    match part.rsplit_once(' ') {
        Some((number, own)) if unit(&whole).as_deref() == Some(own) => {
            format!("{number} of {whole}")
        }
        _ => format!("{part} of {whole}"),
    }
}

/// A count with its noun: `1 run`, `338 runs`.
pub(crate) fn count(n: u64, one: &str, many: &str) -> String {
    format!("{} {}", number(n), if n == 1 { one } else { many })
}

/// How many columns a terminal gives this text.
pub(crate) fn cells(text: &str) -> usize {
    Span::raw(text).width()
}

/// `text` cut to `width` columns, with `…` when it was cut.
pub(crate) fn fit(text: &str, width: usize) -> String {
    if cells(text) <= width {
        return text.to_owned();
    }
    let Some(room) = width.checked_sub(1) else {
        return String::new();
    };
    let mut out = String::new();
    let mut used = 0;
    for g in Span::raw(text).styled_graphemes(Style::new()) {
        used += cells(g.symbol);
        if used > room {
            break;
        }
        out.push_str(g.symbol);
    }
    out.push('…');
    out
}

#[cfg(test)]
mod tests;
