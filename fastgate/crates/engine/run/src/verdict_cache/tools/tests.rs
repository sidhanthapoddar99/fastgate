use super::*;
use fastgate_store::Home;
use std::sync::Barrier;

#[test]
fn many_threads_asking_the_same_question_run_the_tool_once() {
    let dir = tempfile::tempdir().unwrap();
    let keys = Home::fixture(dir.path().join("home")).case_keys().unwrap();

    let query = ToolQuery {
        program: "git".into(),
        args: vec!["--version".into()],
        cwd: dir.path().to_owned(),
        wrap: Vec::new(),
    };
    let path = crate::verdict_cache::test_path::host();
    let mut env = BTreeMap::new();
    env.insert("PATH".into(), path.clone());
    let effective = vec![(OsString::from("PATH"), OsString::from(path))];
    let mut answers = Answers::new(keys);
    answers.set_run_delay(Duration::from_millis(50));

    let threads = 8;
    let barrier = Barrier::new(threads);
    let results: Vec<_> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads)
            .map(|_| {
                let query = &query;
                let effective = &effective;
                let env = &env;
                let answers = &answers;
                let barrier = &barrier;
                scope.spawn(move || {
                    barrier.wait();
                    answers.ask(query, effective, env)
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect()
    });

    let first = results[0].as_ref().expect("git --version succeeded");
    assert!(first.contains("git version"), "{first:?}");
    for result in &results {
        assert_eq!(result.as_ref().ok(), Some(first));
    }
    assert_eq!(
        answers.calls(),
        1,
        "tool must run exactly once across concurrent callers"
    );
}

/// A step can make the folder a target starts in. Until it does, a prepared target's tools are
/// asked from the nearest folder above, whose answer is its own; once the folder is there it is
/// asked itself. A target with no steps, or a folder that vanishes after the choice, still fails.
#[test]
fn a_prepared_target_asks_from_the_nearest_folder_until_its_own_is_made() {
    let dir = tempfile::tempdir().unwrap();
    let keys = Home::fixture(dir.path().join("home")).case_keys().unwrap();
    let parent = dir.path().join("checkout");
    let later = parent.join("made/by/a/step");
    std::fs::create_dir_all(&parent).unwrap();
    std::fs::write(parent.join("pinned"), "parent\n").unwrap();
    let path = crate::verdict_cache::test_path::host();
    let env = BTreeMap::from([("PATH".to_owned(), path.clone())]);
    let effective = vec![(OsString::from("PATH"), OsString::from(path))];
    let answers = Answers::new(keys);
    let ask = |cwd: &Path| {
        let args = ["-c", "cat pinned 2>/dev/null || echo none"];
        answers.ask(&ToolQuery::new("sh", args, cwd), &effective, &env)
    };
    assert_eq!(asked_from(&later, true), parent);
    assert_eq!(ask(asked_from(&later, true)).as_deref(), Ok("parent\n"));
    let unprepared = parent.join("made/by/nothing");
    assert_eq!(asked_from(&unprepared, false), unprepared);
    assert!(ask(asked_from(&unprepared, false)).is_err());
    std::fs::create_dir_all(&later).unwrap();
    std::fs::write(later.join("pinned"), "own\n").unwrap();
    let chosen = asked_from(&later, true);
    assert_eq!(chosen, later);
    assert_eq!(ask(chosen).as_deref(), Ok("own\n"));
    let vanishing = parent.join("made/again");
    std::fs::create_dir_all(&vanishing).unwrap();
    let chosen = asked_from(&vanishing, true).to_owned();
    std::fs::remove_dir(&vanishing).unwrap();
    assert!(ask(&chosen).is_err());
}
