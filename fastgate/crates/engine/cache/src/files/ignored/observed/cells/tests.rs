use super::*;
use std::sync::atomic::AtomicBool;

const KEY: &str = "folder";
/// What one value of `cost` bytes at `KEY` takes from a budget.
fn taken(cost: usize) -> usize {
    cost + KEY.len() + SLOT
}

fn fill(cells: &Cells<u32>, budget: &Budget, key: &str, cost: usize) -> Result<u32, ()> {
    cells.get(budget, Path::new(key), || Ok(7), |_| cost)
}

#[test]
fn every_map_of_one_observation_spends_one_budget() {
    let budget = Budget::new(taken(10) * 2);
    let folders = Cells::<u32>::default();
    let records = Cells::<String>::default();
    assert_eq!(fill(&folders, &budget, KEY, 10), Ok(7));
    let record = records.get(&budget, Path::new(KEY), || Ok::<_, ()>("x".into()), |_| 10);
    assert_eq!(record.as_deref(), Ok("x"));
    assert_eq!(budget.kept(), taken(10) * 2);
    // The budget is spent, so a third value is made for its caller and kept by neither map.
    let other = Cells::<u32>::default();
    assert_eq!(fill(&other, &budget, KEY, 10), Ok(7));
    assert_eq!((other.len(), budget.kept()), (0, taken(10) * 2));
}

#[test]
fn a_value_that_is_not_kept_leaves_no_key() {
    let budget = Budget::new(taken(10));
    let cells = Cells::<u32>::default();
    let failed = cells.get(
        &budget,
        Path::new(KEY),
        || Err::<u32, _>("unreadable"),
        |_| 1,
    );
    assert_eq!(failed, Err("unreadable"));
    assert_eq!(fill(&cells, &budget, KEY, usize::MAX), Ok(7), "too large");
    assert_eq!(fill(&cells, &budget, KEY, 11), Ok(7), "past what is left");
    assert_eq!((cells.len(), budget.kept()), (0, 0));
    // Nothing was kept, so the next caller makes the value again.
    let mut made = 0;
    let again = cells.get(
        &budget,
        Path::new(KEY),
        || {
            made += 1;
            Ok::<_, ()>(8)
        },
        |_| 10,
    );
    assert_eq!((again, made, cells.len()), (Ok(8), 1, 1));
    let kept = cells.get(
        &budget,
        Path::new(KEY),
        || {
            made += 1;
            Ok::<_, ()>(9)
        },
        |_| 10,
    );
    assert_eq!((kept, made), (Ok(8), 1));
}

#[test]
fn an_empty_value_still_pays_for_its_key() {
    let budget = Budget::new(1 << 20);
    let cells = Cells::<u32>::default();
    assert_eq!(fill(&cells, &budget, KEY, 0), Ok(7));
    assert_eq!(budget.kept(), taken(0));
}

/// A caller that waited on a cell whose filler kept nothing finds it out of the map, so it makes
/// its value for itself and spends none of the budget on a cell nobody can reach.
#[test]
fn a_waiter_on_a_cell_that_kept_nothing_spends_no_budget() {
    let budget = Budget::new(1 << 20);
    let cells = Cells::<u32>::default();
    let filling = AtomicBool::new(false);
    let waiters = || {
        let map = cells.cells.lock().unwrap();
        map.get(Path::new(KEY)).map_or(0, Arc::strong_count)
    };
    std::thread::scope(|scope| {
        let first = scope.spawn(|| {
            cells.get(
                &budget,
                Path::new(KEY),
                || {
                    filling.store(true, Ordering::Release);
                    // The map, this caller and the waiter each hold the cell before this fill fails.
                    while waiters() < 3 {
                        std::thread::yield_now();
                    }
                    Err::<u32, _>("unreadable")
                },
                |_| 1,
            )
        });
        // Holding the cell is not enough: the second caller could still lock and fill it first.
        while !filling.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
        let second = fill(&cells, &budget, KEY, 1);
        assert_eq!(first.join().unwrap(), Err("unreadable"));
        assert_eq!(second, Ok(7));
    });
    assert_eq!((cells.len(), budget.kept()), (0, 0));
}
