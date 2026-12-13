use super::*;

#[test]
fn neon_final_git_ignored_tool_dependency_inputs_still_invalidate() {
    let fixture = owned_tree("", "", "");
    for relative in [
        "app/.pixi/envs/default/lib/library.py",
        "app/.yarn/cache/pkg.zip",
        "app/.dart_tool/package_config.json",
        "app/.terraform/modules/service/main.tf",
    ] {
        write(&fixture, relative, "before");
        prime_run(&fixture);
        write(&fixture, relative, "after");
        assert!(
            matches!(
                fixture.lookup_inputs(&fixture.run_inputs().unwrap()),
                Lookup::Miss(_)
            ),
            "a change to {relative} reused the old pass"
        );
    }
}
