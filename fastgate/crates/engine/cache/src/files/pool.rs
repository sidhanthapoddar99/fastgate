//! Work over many files at once, on at most eight threads, that never outlasts its caller.

use fastgate_base::io_pool::{WORKER_THREADS, Work, start_workers};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock, mpsc};
use std::time::Instant;
use std::{io, thread};

const THREADS: usize = 8;
const CHUNK: usize = 64;

type Pool = OnceLock<io::Result<mpsc::SyncSender<Work>>>;
static POOLS: [Pool; THREADS / WORKER_THREADS] = [const { OnceLock::new() }; _];

/// `work` over every item, in the items' order. An item with no answer when `until` passes is
/// `None`. The workers are shared and keep running, so a file system that stalls holds a worker and
/// not the caller.
pub(super) fn each<T, R>(
    items: Arc<Vec<T>>,
    until: Instant,
    work: impl Fn(&T) -> R + Send + Sync + 'static,
) -> Vec<Option<R>>
where
    T: Send + Sync + 'static,
    R: Send + 'static,
{
    let total = items.len();
    let cores = thread::available_parallelism().map_or(1, usize::from);
    let (send, receive) = mpsc::channel();
    let drain = Arc::new(drain(items, until, work));
    let lanes = THREADS.min(cores).min(total.div_ceil(CHUNK));
    let mut started = 0;
    for lane in 0..lanes {
        let (drain, send) = (Arc::clone(&drain), send.clone());
        let pool = POOLS[lane % POOLS.len()].get_or_init(|| start_workers("fastgate-files", || {}));
        let job: Work = Box::new(move || drain(&send));
        started += usize::from(pool.as_ref().is_ok_and(|pool| pool.try_send(job).is_ok()));
    }
    if started == 0 {
        drain(&send);
    }
    drop(send);
    let mut out: Vec<Option<R>> = (0..total).map(|_| None).collect();
    let mut missing = total;
    while missing > 0
        && let Ok((index, answer)) =
            receive.recv_timeout(until.saturating_duration_since(Instant::now()))
    {
        for (slot, answer) in out[index..].iter_mut().zip::<Vec<R>>(answer) {
            *slot = Some(answer);
            missing -= 1;
        }
    }
    out
}

type Answers<R> = mpsc::Sender<(usize, Vec<R>)>;

/// One worker's loop: it takes the next few items until none is left or the time is up.
fn drain<T, R>(items: Arc<Vec<T>>, until: Instant, work: impl Fn(&T) -> R) -> impl Fn(&Answers<R>) {
    let next = AtomicUsize::new(0);
    move |send| {
        loop {
            let first = next.fetch_add(CHUNK, Ordering::Relaxed);
            let Some(chunk) = items.get(first..) else {
                return;
            };
            let answers: Vec<R> = chunk
                .iter()
                .take(CHUNK)
                .take_while(|_| Instant::now() < until)
                .map(&work)
                .collect();
            if answers.is_empty() || send.send((first, answers)).is_err() {
                return;
            }
        }
    }
}
