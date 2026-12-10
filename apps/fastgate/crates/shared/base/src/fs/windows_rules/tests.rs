use super::*;
use crate::bounded_io::MAX_BYTES;

#[test]
fn a_record_lock_covers_no_byte_any_record_or_read_bound_can_reach() {
    let end = RECORD_LOCK_OFFSET
        .checked_add(RECORD_LOCK_LENGTH)
        .expect("the locked range fits in a file offset");
    assert!(RECORD_LOCK_OFFSET > MAX_BYTES as u64 * 1024);
    assert!(RECORD_LOCK_OFFSET > u64::from(u32::MAX) * 1024);
    // An offset past i64::MAX is refused by some filesystems; the lock stays below it.
    assert!(end <= i64::MAX as u64);
}

#[test]
fn only_a_lock_violation_reads_as_held() {
    assert_eq!(lock_failure(Some(ERROR_LOCK_VIOLATION)), LockFailure::Held);
    for other in [
        None,
        Some(ERROR_ACCESS_DENIED),
        Some(ERROR_SHARING_VIOLATION),
        Some(2),
    ] {
        assert_eq!(lock_failure(other), LockFailure::Failed, "{other:?}");
    }
}

#[test]
fn a_taken_name_is_told_apart_from_a_refused_rename() {
    assert!(name_taken(Some(ERROR_FILE_EXISTS)));
    assert!(name_taken(Some(ERROR_ALREADY_EXISTS)));
    assert!(!name_taken(Some(ERROR_ACCESS_DENIED)));
    assert!(!name_taken(None));
}

#[test]
fn a_folder_is_flushed_through_a_handle_that_may_write_past_a_link() {
    let open = folder_flush();
    assert_ne!(open.access, 0, "a handle with no access cannot flush");
    assert_eq!(open.access & GENERIC_WRITE, GENERIC_WRITE);
    assert_ne!(
        open.flags & FILE_FLAG_BACKUP_SEMANTICS,
        0,
        "a folder opens only so"
    );
    assert_eq!(
        open.flags & FILE_FLAG_OPEN_REPARSE_POINT,
        0,
        "a link or junction is followed to the folder it names, as on Unix"
    );
}

#[test]
fn a_pinned_folder_cannot_be_renamed_or_removed_while_held() {
    const FILE_SHARE_DELETE: u32 = 0x4;
    assert_eq!(PINNED_DIR_SHARE & FILE_SHARE_DELETE, 0);
    assert_ne!(PINNED_DIR_SHARE & 0x1, 0, "others can still read it");
    assert!(
        share_mode_binds(PINNED_DIR_ACCESS),
        "the share mode denies delete only on a handle with data access"
    );
}

#[test]
fn only_a_handle_with_data_access_denies_anything_by_its_share_mode() {
    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    const SYNCHRONIZE: u32 = 0x0010_0000;
    assert!(!share_mode_binds(0), "a handle with no access");
    assert!(!share_mode_binds(FILE_READ_ATTRIBUTES | SYNCHRONIZE));
    assert!(share_mode_binds(FILE_LIST_DIRECTORY));
    assert!(share_mode_binds(GENERIC_WRITE));
    assert!(share_mode_binds(0x0001_0000), "delete");
}

#[test]
fn a_reparse_point_is_neither_a_plain_folder_nor_a_plain_file() {
    assert!(plain_folder(FILE_ATTRIBUTE_DIRECTORY));
    assert!(!plain_folder(
        FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT
    ));
    assert!(!plain_folder(0x20));
    assert!(plain_file(0x20));
    assert!(plain_file(0x80));
    assert!(!plain_file(0x20 | FILE_ATTRIBUTE_REPARSE_POINT));
    assert!(!plain_file(FILE_ATTRIBUTE_DIRECTORY));
}

#[test]
fn a_verbatim_drive_or_share_path_compares_as_its_plain_form() {
    assert_eq!(comparable(r"\\?\C:\fg\home"), r"C:\fg\home");
    assert_eq!(comparable(r"\\?\C:"), r"C:");
    assert_eq!(comparable(r"\\?\UNC\host\share\x"), r"\\host\share\x");
    assert_eq!(comparable(r"C:\fg\home"), r"C:\fg\home");
    // A volume path has no plain form, and a verbatim path keeps its `/`.
    let volume = r"\\?\Volume{0b1c}\x";
    assert_eq!(comparable(volume), volume);
    assert_eq!(comparable(r"\\?\C:\a/b"), r"C:\a/b");
    assert_eq!(same_path(r"\\?\C:\FG\Home\", r"c:\fg\home"), Ok(true));
    assert_eq!(same_path(r"\\?\UNC\host\s\x", r"\\HOST\s\x"), Ok(true));
    assert_eq!(same_path(r"\\?\C:\fg\home", r"D:\fg\home"), Ok(false));
    assert_eq!(same_path(r"\\?\C:\fg\home", r"C:\fg\home2"), Ok(false));
}

#[test]
fn a_plain_path_takes_either_separator_and_a_verbatim_one_only_its_own() {
    assert_eq!(same_path(r"C:/fg/home", r"c:\FG\Home"), Ok(true));
    assert_eq!(same_path(r"C:\fg/home\", r"\\?\C:\fg\home"), Ok(true));
    assert_eq!(same_path(r"//host/share/x", r"\\HOST\Share\x"), Ok(true));
    assert_eq!(same_path(r"C:\fg\\home", r"C:\fg\home"), Ok(true));
    assert_eq!(same_path(r"C:/fg/home", r"C:/fg/other"), Ok(false));
    // In a verbatim path `/` is part of a name, so `a/b` is one name there and two in C:\a\b.
    assert_eq!(same_path(r"\\?\C:\a/b", r"C:\a\b"), Ok(false));
}

#[test]
fn what_the_text_cannot_tell_is_undecided_never_a_yes_or_a_no() {
    let undecided = [
        (r"C:\Straße", r"C:\STRASSE", Undecided::CaseBeyondAscii),
        (r"C:\café", r"C:\CAFÉ", Undecided::CaseBeyondAscii),
        (
            r"C:\PROGRA~1\x",
            r"C:\Program Files\x",
            Undecided::ShortName,
        ),
        (r"C:\a\..\b", r"C:\b", Undecided::Rewritten),
        (r"C:\a.", r"C:\a", Undecided::Rewritten),
        (r"fg\home", r"C:\fg\home", Undecided::NotAbsolute),
        (r"C:fg", r"C:\fg", Undecided::NotAbsolute),
        (r"\fg", r"C:\fg", Undecided::NotAbsolute),
        (r"\\.\C:\fg", r"C:\fg", Undecided::NotAbsolute),
        (r"\\?\Volume{0b1c}\x", r"C:\x", Undecided::NoPlainForm),
        (r"\\host\C$\x", r"C:\x", Undecided::NoPlainForm),
    ];
    for (a, b, why) in undecided {
        assert_eq!(same_path(a, b), Err(why), "{a} {b}");
        assert_eq!(same_path(b, a), Err(why), "{b} {a}");
    }
    // Names that differ in plain ASCII, or in depth, are told apart even beside an unsure name.
    assert_eq!(same_path(r"C:\café\a", r"C:\CAFÉ\b"), Ok(false));
    assert_eq!(same_path(r"C:\PROGRA~1", r"C:\Program Files\x"), Ok(false));
    // Non-ASCII letters that are the same bytes are the same name.
    assert_eq!(same_path(r"C:\café", r"c:\café"), Ok(true));
}
