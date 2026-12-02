//! Chromium on Windows runs inside CEF's sandbox bootstrap, shipped as
//! ferrite.exe. It loads ferrite.dll and supplies the sandbox broker context
//! before Ferrite dispatches its app or Chromium helper entry.

use std::cell::Cell;
use std::path::Path;

use cef::args::Args;
use cef::MainArgs;

pub(super) const SANDBOXED: bool = true;

thread_local! {
    // CEF boot and initialization run on the entry/main thread. A plain
    // Cargo-built executable has no broker and cannot render web content.
    static SANDBOX_INFO: Cell<*mut u8> = const { Cell::new(std::ptr::null_mut()) };
}

/// # Safety
/// The bootstrap owns this context and must keep it alive until the app exits.
pub(super) unsafe fn set_sandbox_info(info: *mut u8) {
    SANDBOX_INFO.with(|slot| slot.set(info));
}

pub(super) fn sandbox_info() -> *mut u8 {
    SANDBOX_INFO.with(Cell::get)
}

fn require_sandbox() -> Result<(), String> {
    if sandbox_info().is_null() {
        Err("Visuals require Ferrite's packaged Windows sandbox bootstrap".into())
    } else {
        Ok(())
    }
}

/// Nothing to hold: the DLL stays loaded for the life of the process.
pub(super) struct Library;

impl Library {
    pub(super) fn load(exe: &Path) -> Result<Self, String> {
        require_sandbox()?;
        let dll = exe
            .parent()
            .ok_or("executable has no parent directory")?
            .join("libcef.dll");
        if !dll.exists() {
            return Err(format!(
                "{} not found (visuals need Chromium beside ferrite.exe, as the installer lays it out)",
                dll.display()
            ));
        }
        Ok(Self)
    }
}

/// A helper process, readied to run. Chromium started it from this same
/// executable, so the DLL is beside it.
pub(super) struct Helper {
    args: Args,
}

impl Helper {
    pub(super) fn enter(_exe: &Path) -> Result<Self, String> {
        require_sandbox()?;
        Ok(Self { args: Args::new() })
    }

    pub(super) fn args(&self) -> &MainArgs {
        self.args.as_main_args()
    }
}
