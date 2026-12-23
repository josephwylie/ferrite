fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // The stack `ferrite` itself links with (crates/ferrite/build.rs): a debug
    // build's window draw overflows Windows' default 1 MB.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rustc-link-arg-bins=/STACK:8388608,4096");
    }
}
