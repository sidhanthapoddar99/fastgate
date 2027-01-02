use super::*;
use crate::Store;
use crate::builds::{self, Claim, Stage, claim_catalogue, fixture_tmpfs, resolve_checkout};
use std::fs;

const PAGE: u64 = 4096;
const BUDGET: u64 = 64 * PAGE;
const NO_SAVE: Stage = |_, _, _| panic!("a disposable folder must not enter the compiler saver");

struct Lab {
    root: tempfile::TempDir,
    store: Store,
}

impl Lab {
    fn new() -> Self {
        let root = fixture_tmpfs();
        let store = Store::at(&root.path().join("queue")).unwrap();
        fs::create_dir(root.path().join("work")).unwrap();
        Self { root, store }
    }

    fn step(&self, block: &str, directory: &str, capacity: u64) -> io::Result<RecipeFolder> {
        let recipe = Some(Request::new(block, Path::new(directory), capacity));
        let request = Claim {
            budget: BUDGET,
            grant: capacity,
            recipe,
        };
        let (checkout, identity) = resolve_checkout(&self.root.path().join("work"))?;
        claim_catalogue(&self.store, request, checkout, identity, None).map(RecipeFolder::new)
    }

    fn claim(&self) -> RecipeFolder {
        self.step("test.compile", "out", 8 * PAGE).unwrap()
    }
}

fn fill(folder: &RecipeFolder, bytes: u64) -> PathBuf {
    let file = folder.directory().join("artifact");
    fs::write(&file, vec![4; bytes as usize]).unwrap();
    file
}

#[test]
fn a_block_has_one_writer_and_its_own_files_beside_other_blocks_and_rust() {
    let lab = Lab::new();
    let folder = lab.claim();
    let file = fill(&folder, PAGE);
    assert!(lab.step("test.compile", "out", PAGE).is_err());
    let other = lab.step("test.other", "out", PAGE).unwrap();
    let another = lab.step("test.compile", "separate", PAGE).unwrap();
    for peer in [&other, &another] {
        assert_ne!(folder.directory(), peer.directory());
        assert!(!peer.directory().join("artifact").exists());
    }
    let rust = builds::claim(
        &lab.store,
        BUDGET,
        PAGE,
        &lab.root.path().join("work"),
        None,
    )
    .unwrap();
    assert_eq!(
        builds::clear_idle(&lab.store, u64::MAX, NO_SAVE).unwrap(),
        0
    );
    let use_now = builds::usage(&lab.store).unwrap();
    assert_eq!(use_now.rust.reserved_growth_bytes, PAGE);
    assert_eq!(use_now.recipes.reserved_growth_bytes, 10 * PAGE);
    assert_eq!(use_now.total.reserved_growth_bytes, 11 * PAGE);
    assert_eq!(folder.finish(true).unwrap().bytes, PAGE);
    let warm = lab.claim();
    assert_eq!(warm.directory(), file.parent().unwrap());
    assert!(file.exists());
    let view = builds::inventory(Some(&lab.store)).unwrap();
    assert_eq!(view.usage.recipes.occupied_bytes, PAGE);
    assert_eq!(view.usage.recipes.reserved_growth_bytes, 9 * PAGE);
    drop((other, another, rust, warm));
}

#[test]
fn a_failed_interrupted_or_oversized_step_leaves_no_reusable_files() {
    let lab = Lab::new();
    let first = lab.claim();
    let file = fill(&first, PAGE);
    first.finish(false).unwrap();
    let retry = lab.claim();
    assert!(!file.exists());
    fill(&retry, PAGE);
    drop(retry);
    let interrupted = lab.claim();
    assert!(!file.exists());
    fill(&interrupted, 9 * PAGE);
    assert!(interrupted.finish(true).unwrap().over);
    let next = lab.claim();
    assert!(!file.exists());
    assert!(next.directory().is_dir());
}

#[test]
fn pressure_and_expiry_drop_only_disposable_files() {
    let lab = Lab::new();
    let first = lab.claim();
    let outside = lab.root.path().join("keep");
    fs::write(&outside, "published").unwrap();
    std::os::unix::fs::symlink(&outside, first.directory().join("link")).unwrap();
    let file = fill(&first, PAGE);
    first.finish(true).unwrap();
    let other = lab.step("test.other", "next", BUDGET).unwrap();
    assert!(!file.exists());
    assert!(outside.is_file());
    let folder = fill(&other, PAGE);
    other.finish(true).unwrap();
    assert_eq!(builds::clear_idle(&lab.store, 0, NO_SAVE).unwrap(), 0);
    assert!(folder.exists());
    let freed = builds::clear_usage(&lab.store, u64::MAX, NO_SAVE).unwrap();
    assert_eq!((freed.rust, freed.recipes), (0, PAGE));
    assert!(!folder.exists());
}

#[test]
fn the_owning_home_alone_can_disable_a_warm_recipe_folder() {
    let lab = Lab::new();
    let folder = lab.claim();
    let file = fill(&folder, PAGE);
    let (bucket, mut entry) = folder.cache.pinned_claim().unwrap();
    let home = lab.root.path().join("home");
    entry.home = Some(home.clone());
    disk::save(bucket, &entry).unwrap();
    folder.finish(true).unwrap();
    assert_eq!(
        builds::clear_home(&lab.store, lab.root.path(), NO_SAVE).unwrap(),
        0
    );
    assert!(file.exists());
    assert_eq!(
        builds::clear_home(&lab.store, &home, NO_SAVE).unwrap(),
        PAGE
    );
    assert!(!file.exists());
}

#[test]
fn a_replaced_checkout_cannot_reuse_the_previous_owners_files() {
    let lab = Lab::new();
    let folder = lab.claim();
    let file = fill(&folder, PAGE);
    folder.finish(true).unwrap();
    let checkout = lab.root.path().join("work");
    fs::rename(&checkout, lab.root.path().join("gone")).unwrap();
    fs::create_dir(&checkout).unwrap();
    let next = lab.claim();
    assert!(!file.exists());
    assert!(next.directory().is_dir());
    assert!(lab.step("bad", "../escape", PAGE).is_err());
}

#[test]
fn an_impossible_request_never_evicts_another_block() {
    let lab = Lab::new();
    let warm = lab.claim();
    let file = fill(&warm, PAGE);
    warm.finish(true).unwrap();
    assert!(lab.step("test.new", "two", BUDGET + 1).is_err());
    assert!(file.exists());
}

#[test]
fn only_spare_memory_above_the_measured_demand_can_fund_an_edit() {
    assert!(reservation(0, PAGE, BUDGET).is_err());
    assert!(reservation(PAGE, 0, BUDGET).is_err());
    assert!(reservation(PAGE, 4 * PAGE, 5 * PAGE).is_err());
    assert_eq!(
        reservation(4 * PAGE, 4 * PAGE, 6 * PAGE).unwrap(),
        (5 * PAGE, PAGE)
    );
}

#[test]
fn two_writers_share_spare_memory_and_a_warm_folder_costs_only_its_growth() {
    use fastgate_schedule::model::Registration;
    let lab = Lab::new();
    let owner = Registration {
        run: fastgate_base::RunId::new("folder").unwrap(),
        seq: 1,
        ledger_root: None,
    };
    let start = |block: &str, spare: u64| {
        let (checkout, identity) = resolve_checkout(&lab.root.path().join("work"))?;
        let recipe = Some(Request::new(block, Path::new("out"), 8 * PAGE));
        let request = Claim {
            budget: BUDGET,
            grant: spare,
            recipe,
        };
        claim_catalogue(
            &lab.store,
            request,
            checkout,
            identity,
            Some((owner.clone(), "slice".into())),
        )
    };
    let warm = lab.claim();
    fill(&warm, 6 * PAGE);
    warm.finish(true).unwrap();
    let a = start("test.compile", 9 * PAGE).unwrap();
    assert_eq!(a.growth(), 2 * PAGE);
    assert!(start("test.other", 12 * PAGE).is_err());
    drop(a);
}
