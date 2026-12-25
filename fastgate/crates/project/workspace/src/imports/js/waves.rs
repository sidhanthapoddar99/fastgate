//! One scoped worker pool for multi-wave BFS scanning, avoiding per-wave thread spawns.

use super::{Graph, Scan, Sources, Why, files::NodeOut};
use fastgate_base::threads::own_or_one;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Condvar, Mutex};

const CHUNK: usize = 8;

/// Scans reachable nodes in level-by-level waves, reusing one worker pool when bytes are preloaded.
pub(super) fn follow(scan: &Scan, sources: &Sources<'_>, starts: Vec<usize>, graph: &mut Graph) {
    let mut seen = HashSet::new();
    let starts: Vec<usize> = starts.into_iter().filter(|at| seen.insert(*at)).collect();
    let mut outputs = HashMap::new();
    let mut step = |frontier: Vec<usize>, results: Vec<NodeOut>| {
        let mut next = Vec::new();
        for (at, out) in frontier.into_iter().zip(results) {
            apply_node(scan, at, out, graph, &mut outputs);
            for to in graph.after(at) {
                if seen.insert(to) {
                    next.push(to);
                }
            }
        }
        next
    };
    let threads = own_or_one().min(8);
    if sources.read.is_none() && threads > 1 && scan.paths.names.len() >= 64 {
        run(scan, &sources.files, &sources.tests, threads, starts, step);
        return;
    }
    let mut frontier = starts;
    while !frontier.is_empty() {
        let results = frontier.iter().map(|&at| scan.look(sources, at)).collect();
        frontier = step(frontier, results);
    }
}

fn apply_node(
    scan: &Scan,
    at: usize,
    out: NodeOut,
    graph: &mut Graph,
    outputs: &mut HashMap<String, usize>,
) {
    if let Some((line, why)) = out.wide {
        graph.widen(at, line, why);
    }
    for (to, line, why) in out.edges {
        graph.edge(at, to, line, why);
    }
    for (output, line, why) in out.builds {
        let node = outputs.get(&output).copied().unwrap_or_else(|| {
            let node = graph.group(format!("the build output {output}"));
            if let Some(own) = scan.packages.of(&output) {
                graph.edge(node, scan.groups[own].0, 0, Why::Builds);
            }
            graph.build(node, output.clone());
            outputs.insert(output, node);
            node
        });
        graph.edge(at, node, line, why);
    }
}

struct State {
    wave: usize,
    frontier: Vec<usize>,
    out: Vec<Option<NodeOut>>,
    next: usize,
    done: usize,
    finished: bool,
}

/// Runs `apply` on every wave of `starts`, scanning wide waves in parallel on one persistent pool.
fn run(
    scan: &Scan,
    files: &BTreeMap<String, Option<&[u8]>>,
    tests: &BTreeSet<String>,
    threads: usize,
    starts: Vec<usize>,
    mut apply: impl FnMut(Vec<usize>, Vec<NodeOut>) -> Vec<usize>,
) {
    let shared = Mutex::new(State {
        wave: 0,
        frontier: Vec::new(),
        out: Vec::new(),
        next: 0,
        done: 0,
        finished: false,
    });
    let work_cv = Condvar::new();
    let done_cv = Condvar::new();
    let workers = threads.saturating_sub(1);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| worker_loop(scan, files, tests, &shared, &work_cv, &done_cv));
        }
        let mut frontier = starts;
        while !frontier.is_empty() {
            let results = if frontier.len() < CHUNK * 2 {
                frontier
                    .iter()
                    .map(|&at| scan.look_preloaded(files, tests, at))
                    .collect()
            } else {
                dispatch(
                    scan,
                    files,
                    tests,
                    frontier.clone(),
                    &shared,
                    &work_cv,
                    &done_cv,
                )
            };
            frontier = apply(frontier, results);
        }
        let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
        guard.finished = true;
        work_cv.notify_all();
    });
}

fn dispatch(
    scan: &Scan,
    files: &BTreeMap<String, Option<&[u8]>>,
    tests: &BTreeSet<String>,
    frontier: Vec<usize>,
    shared: &Mutex<State>,
    work_cv: &Condvar,
    done_cv: &Condvar,
) -> Vec<NodeOut> {
    let total = frontier.len();
    {
        let mut s = shared.lock().unwrap_or_else(|e| e.into_inner());
        s.frontier = frontier;
        s.out = (0..total).map(|_| None).collect();
        s.next = 0;
        s.done = 0;
        s.wave += 1;
        work_cv.notify_all();
    }
    drain_chunks(scan, files, tests, shared, done_cv);
    let mut s = shared.lock().unwrap_or_else(|e| e.into_inner());
    s = done_cv
        .wait_while(s, |s| s.done < total)
        .unwrap_or_else(|e| e.into_inner());
    std::mem::take(&mut s.out)
        .into_iter()
        .map(Option::unwrap_or_default)
        .collect()
}

fn worker_loop(
    scan: &Scan,
    files: &BTreeMap<String, Option<&[u8]>>,
    tests: &BTreeSet<String>,
    shared: &Mutex<State>,
    work_cv: &Condvar,
    done_cv: &Condvar,
) {
    let mut seen_wave = 0;
    loop {
        {
            let s = shared.lock().unwrap_or_else(|e| e.into_inner());
            let s = work_cv
                .wait_while(s, |s| !s.finished && s.wave == seen_wave)
                .unwrap_or_else(|e| e.into_inner());
            if s.finished {
                return;
            }
            seen_wave = s.wave;
        }
        drain_chunks(scan, files, tests, shared, done_cv);
    }
}

fn drain_chunks(
    scan: &Scan,
    files: &BTreeMap<String, Option<&[u8]>>,
    tests: &BTreeSet<String>,
    shared: &Mutex<State>,
    done_cv: &Condvar,
) {
    loop {
        let batch: Vec<(usize, usize)> = {
            let mut s = shared.lock().unwrap_or_else(|e| e.into_inner());
            if s.next >= s.frontier.len() {
                return;
            }
            let start = s.next;
            let end = (start + CHUNK).min(s.frontier.len());
            s.next = end;
            (start..end).map(|i| (i, s.frontier[i])).collect()
        };
        let count = batch.len();
        let computed: Vec<(usize, NodeOut)> = batch
            .into_iter()
            .map(|(i, at)| (i, scan.look_preloaded(files, tests, at)))
            .collect();
        let mut s = shared.lock().unwrap_or_else(|e| e.into_inner());
        for (i, out) in computed {
            s.out[i] = Some(out);
        }
        s.done += count;
        if s.done == s.frontier.len() {
            done_cv.notify_one();
        }
    }
}
