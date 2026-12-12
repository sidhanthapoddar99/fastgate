fn main() {
    let target = std::env::var("TARGET").expect("Cargo's target triple");
    println!("cargo:rustc-env=FASTGATE_CACHE_TARGET={target}");
}
