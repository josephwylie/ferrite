//! What the build says of the code that folds a log.

#[path = "../build.rs"]
#[allow(dead_code)]
mod build;
#[path = "../../ferrite-core/src/test_temp.rs"]
mod test_temp;

use std::fs;
use std::path::Path;

/// An index that another fold made must not be taken for one of this, and
/// nobody is asked to remember that: any source it could be made by counts.
#[test]
fn any_change_to_what_may_fold_is_another_fold() {
    let root = std::env::temp_dir().join(format!("ferrite-folds-as-{}", std::process::id()));
    let write = |path: &str, text: &str| {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    write("Cargo.toml", "one");
    write("Cargo.lock", "one");
    write("crates/engine/Cargo.toml", "core = { path = \"../core\" }\nengine = { path = \".\" }\n");
    write("crates/engine/src/store/fold.rs", "one");
    write("crates/core/Cargo.toml", "deep = { path = \"../deep\", features = [] }\n");
    write("crates/core/src/lib.rs", "one");
    write("crates/deep/Cargo.toml", "");
    write("crates/deep/src/lib.rs", "one");
    write("crates/window/src/lib.rs", "one");

    let folds_as = || build::folds_as(&root.join("crates"), "engine", |_: &Path| {});
    let mut before = folds_as();
    assert_eq!(folds_as(), before);
    write("crates/window/src/lib.rs", "it does not fold");
    assert_eq!(folds_as(), before);
    let changed = [
        "crates/engine/src/store/fold.rs",
        "crates/engine/src/store/new.rs",
        "crates/core/src/lib.rs",
        "crates/deep/src/lib.rs",
        "Cargo.toml",
        "Cargo.lock",
    ];
    for path in changed {
        write(path, "two");
        let after = folds_as();
        assert_ne!(after, before, "{path}");
        before = after;
    }
    fs::remove_dir_all(&root).unwrap();
}
