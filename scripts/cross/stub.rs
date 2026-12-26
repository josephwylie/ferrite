//! What typecheck.sh's checks for macOS and Linux run on Windows in place of
//! the C tools those systems build with. A check reads no compiled C, so as a
//! C compiler, archiver, cmake or pkg-config this succeeds and makes an empty
//! file.
//!
//! As RUSTC_WRAPPER it runs rustc as asked, and first supplies the one file
//! each of two crates' build scripts can make only on a Mac.

use std::fs::{self, File};
use std::path::Path;
use std::process::{exit, Command};
use std::time::{Duration, SystemTime};
use std::{env, ffi::OsStr};

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.split_first() {
        Some((rustc, rest)) if Path::new(rustc).file_stem() == Some(OsStr::new("rustc")) => {
            supply_what_a_mac_makes();
            let status = Command::new(rustc).args(rest).status().expect("run rustc");
            exit(status.code().unwrap_or(1));
        }
        _ => stand_in_for_a_c_tool(&args),
    }
}

/// The crate is known by the name cargo gives it: a long command line reaches
/// a wrapper as an `@file`.
fn supply_what_a_mac_makes() {
    let (file, text) = match env::var("CARGO_PKG_NAME").as_deref() {
        Ok("gpui-pre-media") => ("bindings.rs", include_str!("media_bindings.rs")),
        // Read as text and compiled when the app starts, so any text will do.
        Ok("gpui-pre-apple") => ("stitched_shaders.metal", ""),
        _ => return,
    };
    // Unset while cargo builds the build script itself.
    let Some(out) = env::var_os("OUT_DIR") else { return };
    let path = Path::new(&out).join(file);
    fs::write(&path, text).expect("supply a Mac's file");
    // Cargo rebuilds a crate that read a file newer than its build.
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(86_400);
    File::options().write(true).open(&path).and_then(|it| it.set_modified(old)).expect("date a Mac's file");
}

fn stand_in_for_a_c_tool(args: &[String]) {
    // pkg-config: any version the crates here take.
    if args.iter().any(|it| it == "--modversion") {
        return println!("1.9.7");
    }
    let named = args.iter().position(|it| it == "-o").and_then(|at| args.get(at + 1));
    let joined = args.iter().find_map(|it| it.strip_prefix("-o").filter(|it| !it.is_empty()));
    let archive = args.iter().find(|it| it.ends_with(".a"));
    if let Some(out) = named.map(String::as_str).or(joined).or(archive.map(String::as_str)) {
        fs::write(out, "").expect("make an empty output");
    }
}
