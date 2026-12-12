//! The queue's containment line under each fake isolation profile.

use super::{Containment, containment};

/// Every backend's line and JSON name: the Linux ones as they always read, and the Windows
/// and macOS ones kept in the second golden set. A macOS queue never says its memory is
/// capped.
#[test]
fn every_profile_names_its_containment_in_text_and_json() {
    use crate::runview::limits::tests as limits;
    use fastgate_exec::isolation::fake::Profile;
    let schema = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../schemas/commands/queue.json"),
    )
    .expect("the queue schema");
    for profile in Profile::ALL {
        let named = Containment::of(profile.declared().backend);
        let json = serde_json::to_value(named).expect("json");
        assert!(schema.contains(&json.to_string()), "{json}");
        let line = format!("process containment: {}\n", containment(named));
        match profile {
            Profile::LinuxSystemd => {
                assert_eq!(line, "process containment: systemd user scopes\n")
            }
            Profile::LinuxGroup => assert_eq!(
                line,
                "process containment: process groups (no systemd user scope)\n"
            ),
            Profile::Macos => assert!(!line.contains("capped"), "{line}"),
            Profile::Windows => {}
        }
        if matches!(profile, Profile::Windows | Profile::Macos) {
            let now = format!("--- text ---\n{line}--- json ---\n{{\"containment\":{json}}}\n");
            limits::golden(profile, "queue.txt", &now);
        }
    }
}
