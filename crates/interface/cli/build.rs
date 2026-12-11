fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rustc-check-cfg=cfg(fastgate_embedded_version)");
    if std::env::var_os("PROFILE").is_some_and(|profile| profile == "release") {
        println!("cargo::rustc-cfg=fastgate_embedded_version");
        println!("cargo::rerun-if-changed=../../../VERSION");
    }
}
