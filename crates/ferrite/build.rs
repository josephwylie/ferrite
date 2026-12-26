fn main() {
    // Visuals on Windows (ADR 0013): libcef.dll is linked through its import
    // library; both the app DLL and ordinary executable delay-load it.
    // Without this, a build with no Chromium beside it (a lone
    // `cargo install` copy) would fail to start at all. Delay-loaded, it is
    // loaded on the first CEF call, which `visual::boot` makes only once it
    // has seen the DLL there. CEF's own build delay-loads it the same way.
    let windows = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    if windows {
        // The production Window overflows Windows' default 1 MiB main stack
        // during its first layout (packaged run 42567297438, 0xC00000FD).
        // Reserve address space without increasing the initial 4 KiB commit.
        // The CEF bootstrap has its own EXE header, set during staging.
        println!("cargo:rustc-link-arg-bin=ferrite=/STACK:8388608,4096");
    }
    if windows && std::env::var_os("CARGO_FEATURE_CEF").is_some() {
        println!("cargo:rustc-link-arg=/DELAYLOAD:libcef.dll");
    }
    // winresource is built only on Windows, which also checks the app for macOS
    // and Linux (scripts/typecheck.sh).
    #[cfg(windows)]
    if windows {
        println!("cargo:rerun-if-changed=assets/app-icon.ico");
        winresource::WindowsResource::new()
            .set_icon("assets/app-icon.ico")
            .compile()
            .expect("embed the Ferrite application icon");
    }
}
