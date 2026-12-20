//! A case supervisor that gives its case up names why in the run's reason: its own line, not the
//! case's whole standard error, on every system that starts one.

use super::{project, run_with};

#[test]
fn a_supervisor_that_gives_its_case_up_names_its_reason_and_nothing_else() {
    let sample = project(
        r#"
        #[test] fn stops_its_supervisor() {
            for i in 0..200 { eprintln!("noise line {i} from the case"); }
            let parent = std::os::unix::process::parent_id().to_string();
            std::process::Command::new("kill").args(["-TERM", &parent]).status().unwrap();
            std::thread::sleep(std::time::Duration::from_secs(5));
        }
        "#,
    );
    let report = run_with(&sample, 3, &[]);
    assert_eq!(report["verdict"]["state"], "could_not_run", "{report}");
    let reason = report["verdict"]["reason"].as_str().expect("a reason");
    assert!(
        reason.starts_with(
            "the case supervisor did not prove retirement (exit status: 125): \
             fastgate: case supervision failed: "
        ) && !reason.contains("noise line")
            && reason.len() < 600,
        "{reason}"
    );
}
