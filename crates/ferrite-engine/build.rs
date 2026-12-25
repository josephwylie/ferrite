//! Says what the code that folds a log is, for the index that is kept of what
//! it made (`store::history::saved`).

use std::collections::BTreeSet;
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;

fn main() {
    let read = |path: &Path| println!("cargo:rerun-if-changed={}", path.display());
    let folds_as = folds_as(Path::new(".."), "ferrite-engine", read);
    println!("cargo:rustc-env=FERRITE_FOLDS_AS={folds_as:016x}");
}

/// Another number with any change to the sources of `name`, one of `crates`,
/// to those of the crates here that it uses, or to which others are locked and
/// with which features: nobody has to know what of it folds. `read` is told of
/// each path.
pub fn folds_as(crates: &Path, name: &str, read: impl Fn(&Path)) -> u64 {
    let mut used = BTreeSet::new();
    add(crates, name, &mut used);
    let mut hash = DefaultHasher::new();
    let sources = used.iter().flat_map(|name| ["Cargo.toml", "src"].map(|it| crates.join(name).join(it)));
    for path in sources.chain(["Cargo.toml", "Cargo.lock"].map(|it| crates.join("..").join(it))) {
        read(&path);
        hash_all(&path, &mut hash);
    }
    hash.finish()
}

/// `name` and every crate here its manifest names, as deep as that goes.
fn add(crates: &Path, name: &str, used: &mut BTreeSet<String>) {
    if !used.insert(name.into()) {
        return;
    }
    let manifest = fs::read_to_string(crates.join(name).join("Cargo.toml")).expect("a crate has a manifest");
    for (_, path) in manifest.lines().filter_map(|line| line.split_once("path = \"../")) {
        add(crates, path.split('"').next().expect("a path ends"), used);
    }
}

fn hash_all(path: &Path, hash: &mut DefaultHasher) {
    if !path.is_dir() {
        path.file_name().hash(hash);
        fs::read(path).expect("a source can be read").hash(hash);
        return;
    }
    let entries = fs::read_dir(path).expect("a source folder can be read");
    let mut entries: Vec<_> = entries.map(|entry| entry.expect("it can be listed").path()).collect();
    entries.sort();
    for entry in entries {
        hash_all(&entry, hash);
    }
}
