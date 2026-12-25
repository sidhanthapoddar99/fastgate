//! A check with a service that was answered at the start of a gate, and then has to start late
//! because a file it reads changed while the gate ran, gets its service's memory reserved.

use super::*;

#[test]
fn a_late_service_check_in_a_gate_gets_its_service_memory_reserved() {
    let boundary = "\
paths: [api/**]
custom:
  writer:
    type: test
    run: [sh, write.sh]
    reads: [text]
  uses:
    type: test
    run: [sh, check.sh]
    reads: [out/made, seed.txt]
    env: { LOG: 'ROOT', FULL: '{DATABASE_URL}?schema=a' }
    resources: [database]
";
    let files = [
        (".gitignore", "out/\n"),
        ("text", "one\n"),
        ("out/made", "one\n"),
        (
            "write.sh",
            "mkdir -p out\ncat text > out/new\nmv out/new out/made\n",
        ),
        (
            "check.sh",
            "set -eu\ntest -n \"$DATABASE_URL\"\ncat out/made >> \"$LOG/checked\"\n",
        ),
    ];
    project(boundary, &files, |p, state, env| {
        // Settle both checks so both have a stored pass.
        for _ in 0..2 {
            let (doc, out) = p.json(&["gate", "--all", "--json"], env);
            assert!(out.status.success(), "{doc:#} {}", stderr(&out));
        }
        // Now edit `text` so `api.writer` runs while `api.uses` is answered at the start of the
        // gate. `api.writer` rewrites `out/made`, forcing `api.uses` (with `database.fake`) to
        // start late.
        common::write(p.dir.path(), "text", "two\n");
        let (doc, out) = p.json(&["gate", "--all", "--json"], env);
        assert!(
            out.status.success(),
            "late service check should succeed with reserved memory, got exit {:?}: {doc:#} {}",
            out.status.code(),
            stderr(&out)
        );
        let checked = fs::read_to_string(state.join("checked")).unwrap_or_default();
        assert!(
            checked.lines().last() == Some("two"),
            "late service check should have run on updated file: {checked:?}\n{doc:#}"
        );
    });
}
