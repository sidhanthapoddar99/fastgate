//! How times spread out, kept as counts per bucket so a range adds up its days without reading a
//! run. A time goes in a bucket about 2 % of its value wide, and a median or a rank is told as the
//! middle of the bucket it falls in: an estimate within about 1 %, fine enough for a change of 5 %
//! to show. A count of runs is its own bucket, so its median is exact.

/// Buckets per doubling of a time.
const PER_DOUBLING: f64 = 32.0;

/// The bucket of a time in milliseconds: 0 for none, and from 1 on, each about 2 % wider than the
/// one before.
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
pub fn bucket_of(ms: u64) -> i64 {
    match ms {
        0 => 0,
        _ => 1 + (PER_DOUBLING * (ms as f64).log2()).floor() as i64,
    }
}

/// The middle of a time's bucket, in milliseconds, between its edges on a log scale.
#[allow(clippy::cast_precision_loss)]
pub fn middle_of(bucket: i64) -> f64 {
    match bucket {
        ..=0 => 0.0,
        _ => 2f64.powf((bucket as f64 - 0.5) / PER_DOUBLING),
    }
}

/// The median of the counts in `buckets`, sorted by bucket, with `value` giving a bucket's value:
/// the middle one, or the mean of the two middle ones. `None` without any.
#[allow(clippy::cast_precision_loss)]
pub fn median(buckets: &[(i64, u64)], value: impl Fn(i64) -> f64) -> Option<f64> {
    let total: u64 = buckets.iter().map(|(_, n)| n).sum();
    if total == 0 {
        return None;
    }
    let at = |index: u64| {
        let mut seen = 0;
        for &(bucket, n) in buckets {
            seen += n;
            if index < seen {
                return value(bucket);
            }
        }
        0.0
    };
    Some(f64::midpoint(at((total - 1) / 2), at(total / 2)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_reads_back_from_its_bucket_within_about_one_percent() {
        for ms in [1_u64, 7, 999, 60_000, 120_000, 3_600_000, 86_400_000 * 30] {
            let back = middle_of(bucket_of(ms));
            let off = (back - ms as f64).abs() / ms as f64;
            assert!(off < 0.011, "{ms} read back as {back}");
        }
        assert_eq!((bucket_of(0), middle_of(0)), (0, 0.0));
    }

    #[test]
    fn a_median_of_counts_is_the_middle_value_or_the_mean_of_two() {
        let exact = |b: i64| b as f64;
        assert_eq!(median(&[], exact), None);
        assert_eq!(median(&[(1, 2), (5, 1)], exact), Some(1.0));
        assert_eq!(median(&[(1, 1), (3, 1)], exact), Some(2.0));
        assert_eq!(median(&[(1, 1), (2, 1), (9, 2)], exact), Some(5.5));
    }
}
