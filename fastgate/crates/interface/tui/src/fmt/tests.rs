//! How a number is written.

use super::*;

const GB: u64 = 1_000_000_000;

#[test]
fn times_read_as_people_say_them() {
    let read = [
        (0, "0ms"),
        (850, "850ms"),
        (4_200, "4.2s"),
        (9_040, "9s"),
        (58_900, "58s"),
        (161_000, "2m 41s"),
        (125_000, "2m 05s"),
        (24_000_000, "6h 40m"),
        (4_500_000_000, "1,250h 00m"),
    ];
    for (ms, text) in read {
        assert_eq!(took(ms), text);
    }
}

#[test]
fn a_disk_counts_in_thousands_and_memory_in_1024s() {
    let read = [
        (0, "0 GB"),
        (40_000_000, "40 MB"),
        (8_400_000_000, "8.4 GB"),
        (48 * GB, "48 GB"),
        (11_400_000_000, "11.4 GB"),
        (99_960_000_000, "99.9 GB"),
        (211_779_584_000, "211 GB"),
        (182 * GB, "182 GB"),
        (1_402 * GB, "1,402 GB"),
    ];
    for (bytes, text) in read {
        assert_eq!(disk(bytes), text);
    }
    assert_eq!(disk(212_000_000), "212 MB");
    assert_eq!(disk(63_100 * GB), "63.1 TB");
    assert_eq!(disk(999), "999 B");
    assert_eq!(gib(12_025_908_429), "11.2 GiB");
    assert_eq!(gib(12_830_000_000), "11.9 GiB", "11.95 is not yet 12.0");
    assert_eq!(gib(1), "1 MiB", "a little is not nothing");
    assert_eq!(gib(0), "0.0 GiB");
}

#[test]
fn a_small_share_is_not_nothing_and_almost_all_is_not_all() {
    assert_eq!(percent(1, 3).as_deref(), Some("33%"));
    assert_eq!(percent(1, 1000).as_deref(), Some("<1%"));
    assert_eq!(percent(999, 1000).as_deref(), Some("99%"));
    assert_eq!(percent(7, 7).as_deref(), Some("100%"));
    assert_eq!(percent(0, 7).as_deref(), Some("0%"));
    assert_eq!(percent(1, 0), None);
    assert_eq!(percent(196, 1000).as_deref(), Some("20%"));
    assert_eq!(percent_least(196, 1000).as_deref(), Some("19%"));
    assert_eq!(percent_least(1, 1000).as_deref(), Some("<1%"));
    assert_eq!(percent_least(1, 0), None);
    assert_eq!(tenths(22.7), 22.7);
    assert_eq!(tenths(8.97), 8.9);
}

#[test]
fn shown_percents_add_up() {
    for parts in [
        vec![12, 9, 88, 47, 5],
        vec![1, 1, 1],
        vec![0, 7],
        vec![3; 7],
    ] {
        assert_eq!(share_out(&parts, 100).iter().sum::<u64>(), 100, "{parts:?}");
    }
    assert_eq!(share_out(&[0, 0], 100), [0, 0]);
}

#[test]
fn text_is_cut_by_columns_and_says_so() {
    assert_eq!(fit("abcdef", 4), "abc…");
    assert_eq!(fit("abcd", 4), "abcd");
    assert_eq!(fit("日本語", 4), "日…", "a wide sign takes two columns");
    assert_eq!(fit("abc", 0), "");
    assert_eq!(count(1, "run", "runs"), "1 run");
    assert_eq!(count(1_402, "run", "runs"), "1,402 runs");
}
