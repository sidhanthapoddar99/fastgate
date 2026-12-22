use super::*;

const LIMIT: Duration = Duration::from_millis(300);

fn list(n: usize) -> Arc<Vec<usize>> {
    Arc::new((0..n).collect())
}

/// Each look answers in a third of the limit, and the list takes twice the limit.
#[test]
fn a_long_list_may_take_longer_than_one_look() {
    let pool = Pool::start().unwrap();
    let slow = |_: &usize, _| {
        thread::sleep(LIMIT / 3);
        Ok(())
    };
    assert!(pool.each(&list(6), LIMIT, slow).is_ok());
}

#[test]
fn a_look_without_an_answer_ends_the_wait_and_names_its_item() {
    let pool = Pool::start().unwrap();
    let (release, blocked) = mpsc::channel::<()>();
    let blocked = Mutex::new(blocked);
    let hangs = move |item: &usize, _| {
        if *item == 2 {
            let _ = lock(&blocked).recv();
        }
        Ok(())
    };
    let began = Instant::now();
    let ended = pool.each(&list(5), LIMIT, hangs).unwrap_err();
    assert!(matches!(ended, Ended::Silent(Some(2))), "{ended:?}");
    assert!(began.elapsed() >= LIMIT);
    // The other workers still serve.
    assert!(pool.each(&list(5), LIMIT, |_, _| Ok(())).is_ok());
    drop(release);
}

/// Every worker is taken for longer than the limit, by lists whose looks answer.
#[test]
fn a_list_behind_busy_workers_waits_while_they_have_answers() {
    let pool = Arc::new(Pool::start().unwrap());
    let (ready, started) = mpsc::channel();
    let busy: Vec<_> = (0..4)
        .map(|_| {
            let (pool, ready) = (Arc::clone(&pool), ready.clone());
            thread::spawn(move || {
                pool.each(&list(6), LIMIT, move |item, _| {
                    if *item == 0 {
                        let _ = ready.send(());
                    }
                    thread::sleep(LIMIT / 3);
                    Ok(())
                })
            })
        })
        .collect();
    for _ in 0..4 {
        started.recv().unwrap();
    }
    assert!(pool.each(&list(1), LIMIT, |_, _| Ok(())).is_ok());
    for caller in busy {
        assert!(caller.join().unwrap().is_ok());
    }
}

#[test]
fn a_list_behind_workers_that_all_hang_does_not_wait_for_ever() {
    let pool = Arc::new(Pool::start().unwrap());
    let (release, blocked) = mpsc::channel::<()>();
    let blocked = Arc::new(Mutex::new(blocked));
    let hung: Vec<_> = (0..4)
        .map(|_| {
            let (pool, blocked) = (Arc::clone(&pool), Arc::clone(&blocked));
            thread::spawn(move || {
                pool.each(&list(1), LIMIT, move |_, _| {
                    let _ = lock(&blocked).recv();
                    Ok(())
                })
            })
        })
        .collect();
    for caller in hung {
        assert!(matches!(caller.join().unwrap(), Err(Ended::Silent(_))));
    }
    let ended = pool.each(&list(1), LIMIT, |_, _| Ok(())).unwrap_err();
    assert!(matches!(ended, Ended::Silent(None)), "{ended:?}");
    drop(release);
}

#[test]
fn a_refused_item_ends_the_list_with_its_reason() {
    let pool = Pool::start().unwrap();
    let refuses = |item: &usize, _| match item {
        1 => Err("changed".to_owned()),
        2 => panic!("a look after the refusal"),
        _ => Ok(()),
    };
    let ended = pool.each(&list(3), LIMIT, refuses).unwrap_err();
    assert!(
        matches!(&ended, Ended::Refused(why) if why == "changed"),
        "{ended:?}"
    );
}
