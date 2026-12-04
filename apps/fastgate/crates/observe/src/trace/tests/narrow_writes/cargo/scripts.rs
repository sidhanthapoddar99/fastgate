use super::*;
use crate::CargoScriptRole;

fn script_target(setup: &Setup) -> (PathBuf, CargoBookkeeping) {
    let target = make_target(setup).target().to_owned();
    let proof = setup
        .capture()
        .with_filesystem_paths(None, std::slice::from_ref(&target))
        .with_script_target(&target);
    (
        target.join("debug/build/demo/0123456789abcdef/out/build_script_build"),
        proof,
    )
}

#[test]
fn an_exact_script_exec_keeps_its_helpers_and_only_an_environment_digest() {
    let setup = Setup::new();
    let (path, proof) = script_target(&setup);
    let events = format!(
        "1 vfork() = 2\n\
         2 execve(\"{}\", [\"build_script_build\"], [\"UNDECLARED=fixture-value\", \"OUT_DIR=/p/build\", \"DEP_Z_INCLUDE=/usr/include\"]) = 0\n\
         2 vfork() = 3\n\
         3 execve(\"/usr/bin/cc\", [\"cc\"], [\"PATH=/usr/bin\"]) = 0\n\
         3 openat(AT_FDCWD</p>, \"/usr/include/stdio.h\", O_RDONLY) = 4</usr/include/stdio.h>\n\
         3 +++ exited with 0 +++\n\
         2 +++ exited with 0 +++\n",
        path.display()
    );
    let log = setup.finish(&events, Some(proof)).unwrap();
    let scripts = log.cargo_scripts().unwrap();
    let [script] = scripts.execs.as_slice() else {
        panic!("expected one script exec, got {scripts:?}");
    };
    assert_eq!(script.role, CargoScriptRole::Execute);
    assert_eq!(script.path, path);
    let environment = script
        .environment
        .as_ref()
        .expect("complete exec environment");
    assert_eq!(environment.out_dir.as_deref(), Some(Path::new("/p/build")));
    assert_ne!(environment.dependencies, fastgate_tree::Digest::of(b""));
    let header = log
        .questions()
        .iter()
        .find(|call| call.call == "openat")
        .unwrap();
    assert!(scripts.calls.iter().any(|call| {
        call.order == header.order && call.pid == header.pid && call.epoch == script.epoch
    }));
    assert!(
        !serde_json::to_string(&log)
            .unwrap()
            .contains("fixture-value")
    );
}

#[test]
fn an_unverified_exec_cannot_become_a_script_owner() {
    let setup = Setup::new();
    let (path, proof) = script_target(&setup);
    let events = format!(
        "1 vfork() = 2\n\
         2 execve(\"/usr/bin/bash\", [\"bash\"], []) = 0\n\
         2 vfork() = 3\n\
         3 execve(\"{}\", [\"build_script_build\"], [\"HOME=/home/fixture\"]) = 0\n\
         3 +++ exited with 0 +++\n\
         2 +++ exited with 0 +++\n",
        path.display()
    );
    let log = setup.finish(&events, Some(proof)).unwrap();
    assert!(log.cargo_scripts().unwrap().execs.is_empty());
}

#[test]
fn a_script_tree_that_connects_to_a_nonlocal_address_refuses() {
    let setup = Setup::new();
    let (path, proof) = script_target(&setup);
    let events = format!(
        "1 vfork() = 2\n\
         2 execve(\"{}\", [\"build_script_build\"], []) = 0\n\
         2 socket(AF_INET, SOCK_STREAM, 0) = 4<TCP:[7]>\n\
         2 connect(4<TCP:[7]>, {{sa_family=AF_INET, sin_port=htons(80), sin_addr=inet_addr(\"192.0.2.1\")}}, 16) = -1 ECONNREFUSED (Connection refused)\n\
         2 +++ exited with 0 +++\n",
        path.display()
    );
    assert_eq!(setup.finish(&events, Some(proof)), Err(Unkeyable::Network));
}

#[test]
fn a_script_can_only_write_its_output_or_private_scratch() {
    let setup = Setup::new();
    let (script, proof) = script_target(&setup);
    let out = script.parent().unwrap();
    let generated = out.join("generated.h");
    let events = |path: &Path| {
        format!(
            "1 vfork() = 2\n\
             2 execve(\"{}\", [\"build_script_build\"], [\"OUT_DIR={}\"]) = 0\n\
             2 openat(AT_FDCWD</p>, \"{}\", O_CREAT|O_EXCL|O_WRONLY, 0600) = 4<{}>\n\
             2 write(4<{}>, \"test\", 4) = 4\n\
             2 +++ exited with 0 +++\n",
            script.display(),
            out.display(),
            path.display(),
            path.display(),
            path.display()
        )
    };
    setup
        .finish(&events(&generated), Some(proof.clone()))
        .unwrap();
    for path in [Path::new("/tmp/foreign"), &out.join("../outside")] {
        assert!(matches!(setup.finish(&events(path), Some(proof.clone())),
                Err(Unkeyable::UnsupportedOperation(ref why)) if why.contains("build script wrote")));
    }
}
