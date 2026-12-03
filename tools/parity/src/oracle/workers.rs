//! Split independent requests into workers and keep the answers in input order.

pub(super) fn parallel_cases<T: Send>(
    cases: &[Vec<String>],
    workers: usize,
    run: impl Fn(&[Vec<String>], usize) -> Vec<T> + Sync,
) -> Vec<T> {
    if cases.is_empty() {
        return Vec::new();
    }
    if workers <= 1 || cases.len() == 1 {
        return run(cases, 0);
    }

    let chunk_size = cases.len().div_ceil(workers);
    std::thread::scope(|scope| {
        let threads: Vec<_> = cases
            .chunks(chunk_size)
            .enumerate()
            .map(|(index, chunk)| {
                let run = &run;
                scope.spawn(move || run(chunk, index * chunk_size))
            })
            .collect();
        threads
            .into_iter()
            .flat_map(|thread| match thread.join() {
                Ok(answers) => answers,
                Err(panic) => std::panic::resume_unwind(panic),
            })
            .collect()
    })
}
