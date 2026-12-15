use super::*;

fn redactor() -> Redactor {
    Redactor {
        secrets: vec!["s3cr3t-value".into()],
        checkouts: vec!["/work/home/ana/code/app".into()],
        homes: vec!["/work/home/ana".into()],
        projects: vec!["app".into()],
        hosts: vec!["ana-laptop.lan".into(), "ana-laptop".into()],
        users: vec!["ana".into()],
    }
}

fn rules(done: &[Redaction]) -> Vec<(&'static str, usize)> {
    done.iter().map(|r| (r.rule, r.count)).collect()
}

#[test]
fn the_checkout_goes_before_the_home_that_holds_it() {
    let (text, done) = redactor().apply(
        "/work/home/ana/code/app/src/lib.rs and /work/home/ana/notes, in /work/home/ana/code/app",
    );
    assert_eq!(text, "src/lib.rs and ~/notes, in .");
    assert_eq!(rules(&done), [("checkout", 2), ("home", 1)]);
}

#[test]
fn a_folder_matches_only_whole_path_parts() {
    let (text, done) = redactor().apply("/work/home/anabel/x /srv/work/home/ana/y");
    assert_eq!(text, "<path> <path>");
    assert_eq!(rules(&done), [("path", 2)]);
}

#[test]
fn other_absolute_paths_go_but_the_system_s_own_stay() {
    let (text, done) = redactor().apply(
        "ran /usr/bin/cc and /etc/os-release, wrote /var/tmp/x/y and /dev/shm/z, saw C:\\Users\\q\\f \
         and https://github.com/o/r",
    );
    assert_eq!(
        text,
        "ran /usr/bin/cc and /etc/os-release, wrote <path> and <path>, saw <path> \
         and https://github.com/o/r"
    );
    assert_eq!(rules(&done), [("path", 3)]);
}

#[test]
fn names_go_only_as_whole_words_and_hosts_in_any_case() {
    let (text, done) = redactor().apply("ana on ANA-LAPTOP.lan built app; banana and apple stay");
    assert_eq!(
        text,
        "<user> on <host> built <project>; banana and apple stay"
    );
    assert_eq!(rules(&done), [("project", 1), ("host", 1), ("user", 1)]);
}

#[test]
fn secrets_and_url_passwords_are_masked_first() {
    let (text, done) = redactor().apply("token s3cr3t-value at postgres://u:pw1234@db/x");
    assert!(
        !text.contains("s3cr3t-value") && !text.contains("pw1234"),
        "{text}"
    );
    assert_eq!(
        done[0],
        Redaction {
            rule: "secret",
            count: 2
        }
    );
}

#[test]
fn a_one_letter_name_or_root_folder_is_never_a_rule() {
    let r = Redactor {
        users: vec!["a".into()],
        homes: vec!["/".into()],
        ..Redactor::default()
    };
    let (text, done) = r.apply("a b c");
    assert_eq!(text, "a b c");
    assert!(done.is_empty());
}
