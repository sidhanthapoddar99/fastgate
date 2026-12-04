use super::*;
use std::fs::File;

fn live() -> Statx {
    let file = File::open("/proc/self/exe").unwrap();
    statx(&file, "", AtFlags::EMPTY_PATH, FIELDS).unwrap()
}

#[test]
fn every_field_distinguishes_a_stamp() {
    let original = live();
    let stamp = Stamp::from_statx(&original).unwrap();
    let edits: [fn(&mut Statx); 12] = [
        |s| s.stx_mnt_id ^= 1,
        |s| s.stx_dev_major ^= 1,
        |s| s.stx_dev_minor ^= 1,
        |s| s.stx_ino ^= 1,
        |s| s.stx_mode ^= 0o1,
        |s| s.stx_uid ^= 1,
        |s| s.stx_gid ^= 1,
        |s| s.stx_nlink ^= 1,
        |s| s.stx_size ^= 1,
        |s| s.stx_btime.tv_nsec ^= 1,
        |s| s.stx_mtime.tv_nsec ^= 1,
        |s| s.stx_ctime.tv_nsec ^= 1,
    ];
    for edit in edits {
        let mut other = original;
        edit(&mut other);
        assert_ne!(Stamp::from_statx(&other).unwrap(), stamp);
    }
}

#[test]
fn a_missing_field_or_an_impossible_time_gives_no_stamp() {
    let original = live();
    for missing in [StatxFlags::BTIME, UNIQUE_MOUNT, StatxFlags::NLINK] {
        let mut other = original;
        other.stx_mask &= !missing.bits();
        assert_eq!(Stamp::from_statx(&other), Err(Refused::Incomplete));
    }
    let mut late = original;
    late.stx_mtime.tv_nsec = 1_000_000_000;
    assert_eq!(Stamp::from_statx(&late), Err(Refused::Incomplete));
    let mut far = original;
    far.stx_ctime.tv_sec = i64::MAX;
    assert_eq!(Stamp::from_statx(&far), Err(Refused::Incomplete));
}

#[test]
fn the_byte_layout_is_fixed() {
    let mut stat = live();
    stat.stx_mnt_id = 0x0102_0304_0506_0708;
    stat.stx_ino = 9;
    stat.stx_size = 10;
    stat.stx_mode = 0o100_644;
    stat.stx_ctime.tv_sec = 1;
    stat.stx_ctime.tv_nsec = 5;
    stat.stx_rdev_major = 5;
    stat.stx_rdev_minor = 1;
    let bytes = Stamp::from_statx(&stat).unwrap().to_bytes();
    assert_eq!(&bytes[0..8], &[8, 7, 6, 5, 4, 3, 2, 1]);
    assert_eq!(bytes[16], 9);
    assert_eq!(bytes[24], 10);
    assert_eq!(&bytes[48..56], &1_000_000_005_i64.to_le_bytes());
    assert_eq!(&bytes[56..60], &0o100_644_u32.to_le_bytes());
    assert_eq!(&bytes[72..80], &[0; 8]);
}

fn terminal() -> Statx {
    let mut stat = live();
    stat.stx_mode = 0o020_666;
    stat.stx_rdev_major = 5;
    stat.stx_rdev_minor = 0;
    stat
}

#[test]
fn character_device_number_round_trips_in_the_last_eight_bytes() {
    let mut stat = terminal();
    stat.stx_rdev_minor = 2;
    let stamp = Stamp::from_statx(&stat).unwrap();
    let bytes = stamp.to_bytes();
    assert_eq!(&bytes[72..80], &[5, 0, 0, 0, 2, 0, 0, 0]);
    assert_eq!(Stamp::from_bytes(&bytes).unwrap().rdev(), Some((5, 2)));
    assert_eq!(Stamp::from_statx(&live()).unwrap().rdev(), None);
}

#[test]
fn character_device_identity_ignores_times_and_retains_kind_number_and_permissions() {
    let input = terminal();
    let expected = Stamp::from_statx(&input).unwrap();
    let mut timed = input;
    timed.stx_btime.tv_sec += 1;
    timed.stx_mtime.tv_sec += 1;
    timed.stx_ctime.tv_sec += 1;
    let timed = Stamp::from_statx(&timed).unwrap();
    assert_ne!(timed, expected);
    assert!(expected.same_character_device(&timed));

    let edits: [fn(&mut Statx); 8] = [
        |s| s.stx_mode = 0o100_666,
        |s| s.stx_rdev_major ^= 1,
        |s| s.stx_rdev_minor ^= 1,
        |s| s.stx_mode ^= 1,
        |s| s.stx_uid ^= 1,
        |s| s.stx_gid ^= 1,
        |s| s.stx_nlink ^= 1,
        |s| s.stx_mnt_id += 1,
    ];
    for edit in edits {
        let mut other = input;
        edit(&mut other);
        assert!(!expected.same_character_device(&Stamp::from_statx(&other).unwrap()));
    }
}

#[test]
fn decoding_refuses_bytes_no_stamp_has() {
    let stamp = Stamp::from_statx(&live()).unwrap();
    let bytes = stamp.to_bytes();
    assert_eq!(Stamp::from_bytes(&bytes), Some(stamp));
    let mut reserved = bytes;
    reserved[79] = 1;
    assert_eq!(Stamp::from_bytes(&reserved), None);
    let mut no_mount = bytes;
    no_mount[0..8].fill(0);
    assert_eq!(Stamp::from_bytes(&no_mount), None);
    let mut no_kind = bytes;
    no_kind[56..60].copy_from_slice(&0o644_u32.to_le_bytes());
    assert_eq!(Stamp::from_bytes(&no_kind), None);
}

fn changed_at(nanos: i64) -> Stamp {
    let mut stat = live();
    stat.stx_ctime.tv_sec = nanos.div_euclid(1_000_000_000);
    stat.stx_ctime.tv_nsec = u32::try_from(nanos.rem_euclid(1_000_000_000)).unwrap();
    Stamp::from_statx(&stat).unwrap()
}

#[test]
fn a_stamp_settles_once_the_clock_passes_its_ctime() {
    let precise = changed_at(5_000_000_001);
    assert!(!precise.settled(Coarse::from_nanos(5_000_000_000)));
    assert!(!precise.settled(Coarse::from_nanos(5_000_000_001)));
    assert!(precise.settled(Coarse::from_nanos(5_000_000_002)));
}

#[test]
fn a_coarse_ctime_settles_two_seconds_later() {
    let coarse = changed_at(5_000_000_000);
    assert!(!coarse.settled(Coarse::from_nanos(7_000_000_000)));
    assert!(coarse.settled(Coarse::from_nanos(7_000_000_001)));
    assert!(!coarse.settled(Coarse::from_nanos(i64::MIN)));
}
