//! Where a headless run keeps its credentials (ADR 0038): in its own Store,
//! never in the operator's credential store. `keyring` makes every entry of
//! the process through one builder, so replacing it covers a remote link's
//! secret (`ferrite_core::machine::remote`) and a held account's token
//! (`ferrite_server`'s `accounts`) alike.
//!
//! Release builds never have this module: it is behind `headless`. The files
//! also need `debug_assertions`, which both release profiles leave out. A
//! headless build in one of those holds credentials in memory alone.

use std::path::Path;

/// Keeps every credential this process makes in `store`, from here on.
pub(crate) fn keep_in(store: &Path) {
    #[cfg(debug_assertions)]
    let builder = files::builder(store.join("credentials"));
    #[cfg(not(debug_assertions))]
    let builder = {
        let _ = store;
        keyring::mock::default_credential_builder()
    };
    keyring::set_default_credential_builder(builder);
}

#[cfg(debug_assertions)]
mod files {
    use std::any::Any;
    use std::io;
    use std::path::PathBuf;

    use keyring::credential::{Credential, CredentialApi, CredentialBuilder, CredentialBuilderApi};
    use keyring::{Error, Result};

    pub(super) fn builder(folder: PathBuf) -> Box<CredentialBuilder> {
        Box::new(Folder(folder))
    }

    struct Folder(PathBuf);

    impl CredentialBuilderApi for Folder {
        fn build(
            &self,
            _target: Option<&str>,
            service: &str,
            user: &str,
        ) -> Result<Box<Credential>> {
            Ok(Box::new(Entry(self.0.join(service).join(user))))
        }

        fn as_any(&self) -> &dyn Any {
            self
        }
    }

    #[derive(Debug)]
    struct Entry(PathBuf);

    impl CredentialApi for Entry {
        fn set_secret(&self, secret: &[u8]) -> Result<()> {
            ferrite_core::machine::remote::write_private(&self.0, secret).map_err(failed)
        }

        fn get_secret(&self) -> Result<Vec<u8>> {
            std::fs::read(&self.0).map_err(failed)
        }

        fn delete_credential(&self) -> Result<()> {
            std::fs::remove_file(&self.0).map_err(failed)
        }

        fn as_any(&self) -> &dyn Any {
            self
        }
    }

    fn failed(error: io::Error) -> Error {
        match error.kind() {
            io::ErrorKind::NotFound => Error::NoEntry,
            _ => Error::PlatformFailure(Box::new(error)),
        }
    }
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use super::*;
    use keyring::{Entry, Error};

    #[test]
    fn a_runs_credentials_live_and_end_with_its_store() {
        let store = std::env::temp_dir().join("run-credentials");
        std::fs::create_dir_all(&store).unwrap();
        keep_in(&store);
        let entry = |service, user| Entry::new(service, user).unwrap();

        assert!(matches!(
            entry("link", "one").get_password(),
            Err(Error::NoEntry)
        ));
        entry("link", "one").set_password("first").unwrap();
        entry("link", "two").set_password("second").unwrap();
        entry("link", "one").set_password("renewed").unwrap();
        assert_eq!(entry("link", "one").get_password().unwrap(), "renewed");
        assert_eq!(entry("link", "two").get_password().unwrap(), "second");
        entry("link", "one").delete_credential().unwrap();
        assert!(matches!(
            entry("link", "one").delete_credential(),
            Err(Error::NoEntry)
        ));

        std::fs::remove_dir_all(&store).unwrap();
        assert!(matches!(
            entry("link", "two").get_password(),
            Err(Error::NoEntry)
        ));
    }
}
