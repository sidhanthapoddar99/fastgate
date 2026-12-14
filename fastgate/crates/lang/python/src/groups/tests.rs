use super::*;

fn files<'a>(files: impl IntoIterator<Item = (&'a str, f64)>) -> BTreeMap<String, FileRecord> {
    let record = |ms| FileRecord {
        ms,
        ..FileRecord::default()
    };
    files
        .into_iter()
        .map(|(name, ms)| (name.to_owned(), record(ms)))
        .collect()
}

fn many(count: usize, ms: f64) -> BTreeMap<String, FileRecord> {
    let names: Vec<_> = (0..count).map(|n| format!("test_{n:02}.py")).collect();
    files(names.iter().map(|name| (name.as_str(), ms)))
}

fn split(files: &BTreeMap<String, FileRecord>, width: u32) -> Vec<Vec<String>> {
    groups(files, 500.0, width, &[])
}

fn holding<'a>(split: &'a [Vec<String>], name: &str) -> &'a Vec<String> {
    split
        .iter()
        .find(|group| group.iter().any(|file| file == name))
        .expect("a group")
}

#[test]
fn every_file_is_in_one_group() {
    let files = many(20, 1000.0);
    let split = split(&files, 8);
    assert_eq!(split.len(), 7, "{split:?}");
    let mut names: Vec<_> = split.into_iter().flatten().collect();
    names.sort();
    assert_eq!(names, files.into_keys().collect::<Vec<_>>());
}

#[test]
fn one_slow_file_has_a_group_of_its_own_and_sets_the_number_of_groups() {
    let mut files = many(10, 1000.0);
    files.extend(self::files([("slow.py", 9000.0)]));
    // Nothing ends before the slow file, so three groups are as fast as eight.
    let split = split(&files, 8);
    assert_eq!(split.len(), 3, "{split:?}");
    assert_eq!(holding(&split, "slow.py"), &["slow.py"]);
}

#[test]
fn a_short_suite_is_one_group_and_no_files_are_none() {
    assert_eq!(split(&many(20, 10.0), 8).len(), 1);
    assert!(split(&BTreeMap::new(), 8).is_empty());
}

#[test]
fn six_uneven_files_use_the_second_core() {
    let uneven = [
        ("a", 4000.0),
        ("b", 100.0),
        ("c", 900.0),
        ("d", 2500.0),
        ("e", 300.0),
        ("f", 1200.0),
    ];
    assert_eq!(split(&files(uneven), 2).len(), 2);
}

#[test]
fn a_file_is_grouped_with_the_file_it_needs() {
    let mut files = many(8, 1000.0);
    for (name, need) in [
        ("test_00.py", "test_05.py"),
        ("test_07.py", "test_00.py"),
        ("test_03.py", "gone.py"),
    ] {
        files.get_mut(name).expect("a file").needs = Some(need.to_owned());
    }
    let split = split(&files, 4);
    assert_eq!(split.iter().flatten().count(), 8);
    assert_eq!(holding(&split, "test_00.py"), holding(&split, "test_05.py"));
    assert_eq!(holding(&split, "test_00.py"), holding(&split, "test_07.py"));
}

#[test]
fn the_groups_of_the_last_run_stay_until_they_cost_too_much() {
    let mut files = many(4, 2000.0);
    let last = [["test_01.py", "test_02.py"], ["test_00.py", "test_03.py"]];
    let last = last.map(|group| group.map(str::to_owned).to_vec());
    let mut same = |name: &str, ms: f64| {
        files.get_mut(name).expect("a file").ms = ms;
        let split = groups(&files, 500.0, 2, &last);
        holding(&split, "test_01.py").contains(&"test_02.py".to_owned())
    };
    assert!(same("test_02.py", 2300.0));
    assert!(!same("test_01.py", 6000.0));
}

#[test]
fn parts_hold_every_file_once_and_take_about_as_long() {
    let files = files([("a", 9.0), ("b", 5.0), ("c", 4.0), ("d", 1.0)]);
    let cut = parts(&files, 2);
    let mut all: Vec<_> = cut.iter().flatten().cloned().collect();
    all.sort_unstable();
    assert_eq!(all, ["a", "b", "c", "d"]);
    assert!(
        cut.contains(&vec!["b".to_owned(), "c".to_owned()]),
        "{cut:?}"
    );
    assert_eq!(parts(&files, 9).len(), 4);
}
