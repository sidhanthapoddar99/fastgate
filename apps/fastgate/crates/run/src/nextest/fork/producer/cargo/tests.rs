use super::*;

#[test]
fn a_path_only_compiler_wrapper_is_ineligible() {
    let cargo = Path::new(env!("CARGO")).canonicalize().unwrap();
    let bin = cargo.parent().unwrap();
    let rustup = bin.ancestors().nth(3).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let wrapper = temp.path().join("rustc");
    fs::copy("/bin/true", wrapper).unwrap();
    let path = std::env::join_paths([temp.path(), bin]).unwrap();
    let until = Instant::now() + Duration::from_secs(2);

    let native = Toolchain::resolve(temp.path(), bin.as_os_str(), rustup, until, None).unwrap();
    assert_eq!(native.cargo(), cargo);
    assert!(Toolchain::resolve(temp.path(), &path, rustup, until, None).is_err());
}
