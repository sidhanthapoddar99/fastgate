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
    };
    let path = std::env::var("PATH").unwrap_or_default();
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
