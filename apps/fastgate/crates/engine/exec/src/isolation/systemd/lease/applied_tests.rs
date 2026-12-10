use super::applied;
use crate::capabilities::{Applied, Limit, NotApplied};

fn slice(max: &str, swap: &str, weight: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("fixture slice");
    for (file, value) in [
        ("memory.max", max),
        ("memory.swap.max", swap),
        ("cpu.weight", weight),
    ] {
        std::fs::write(dir.path().join(file), format!("{value}\n")).expect("fixture limit");
    }
    dir
}

#[test]
fn a_lease_slice_that_holds_its_limits_reads_back_as_kernel_held() {
    let dir = slice("4096", "0", "100");
    assert_eq!(
        applied(dir.path(), 4096, 100),
        Applied {
            memory: Limit::Kernel(4096),
            swap_off: Limit::Kernel(()),
            cpu_weight: Limit::Kernel(100),
            ..Applied::not_asked()
        }
    );
}

#[test]
fn a_limit_that_reads_back_other_than_asked_or_not_at_all_is_unverified() {
    let dir = slice("max", "4096", "10");
    let read = applied(dir.path(), 4096, 100);
    assert!(matches!(
        read.memory,
        Limit::NotApplied { asked: 4096, why: NotApplied::Unverified { ref why } }
            if why.contains("no numeric limit")
    ));
    assert!(matches!(
        read.swap_off,
        Limit::NotApplied { why: NotApplied::Unverified { ref why }, .. } if why.contains("not 0")
    ));
    assert!(matches!(
        read.cpu_weight,
        Limit::NotApplied { asked: 100, why: NotApplied::Unverified { ref why } }
            if why.contains("not 100")
    ));
    std::fs::remove_file(dir.path().join("cpu.weight")).expect("remove the weight");
    assert!(matches!(
        applied(dir.path(), 4096, 100).cpu_weight,
        Limit::NotApplied { why: NotApplied::Unverified { ref why }, .. }
            if why.contains("could not be read")
    ));
}
