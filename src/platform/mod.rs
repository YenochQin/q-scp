//! Platform boundary. Browsing alone never grants a transfer capability.
use crate::directory::Entry;
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io::Result,
    path::{Path, PathBuf},
};

mod environment;
pub use environment::*;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::*;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

#[cfg(target_os = "linux")]
pub mod demo;
#[cfg(not(target_os = "linux"))]
#[path = "no_demo.rs"]
pub mod demo;

/// New platforms tag their IDs. Linux keeps its legacy [device, inode] encoding.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Identity {
    MacOS(u64, u64),
    Windows {
        volume: u64,
        file_id: [u8; 16],
    },
    #[serde(untagged)]
    Linux(u64, u64),
}

impl Identity {
    pub fn native(&self) -> bool {
        match self {
            Self::Linux(..) => cfg!(target_os = "linux"),
            Self::MacOS(..) => cfg!(target_os = "macos"),
            Self::Windows { .. } => cfg!(windows),
        }
    }
}

pub type Names = Box<dyn Iterator<Item = Result<OsString>>>;

/// All arguments other than the symlink payload are single child names.
/// A successful commit consumes the temporary name in this same directory.
pub trait Pinned {
    fn identity(&self) -> Result<Identity>;
    fn stat(&self, name: &OsStr) -> Result<Entry>;
    fn children(&self, name: &OsStr) -> Result<Names>;
    fn mkdir(&self, name: &OsStr) -> Result<()>;
    fn read_link(&self, name: &OsStr) -> Result<PathBuf>;
    fn symlink(&self, target: &Path, name: &OsStr) -> Result<()>;
    fn open(&self, name: &OsStr) -> Result<File>;
    fn create(&self, name: &OsStr) -> Result<File>;
    fn remove_temp(&self, name: &OsStr) -> Result<()>;
    fn commit(&self, temp: &OsStr, name: &OsStr, replace: bool) -> Result<()>;
}

/// Release the lock explicitly. A concurrent fork may temporarily retain a copy
/// of the descriptor until exec, even with close-on-exec set.
pub struct PrivateLock(File);
impl PrivateLock {
    pub fn acquire(dir: &Path, name: &str, busy: &'static str) -> Result<Self> {
        let file = lock_file(dir, name)?;
        file.try_lock().map_err(|e| match e {
            std::fs::TryLockError::WouldBlock => std::io::Error::other(busy),
            std::fs::TryLockError::Error(e) => e,
        })?;
        Ok(Self(file))
    }
}
impl Drop for PrivateLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

pub fn require_transfer() -> std::result::Result<(), &'static str> {
    if cfg!(windows) {
        Err("Windows 安全写入尚未启用，当前仅支持浏览")
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn old_linux_ids_are_readable_but_cannot_match_a_different_platform() {
        let id: Identity = serde_json::from_str("[1,2]").unwrap();
        assert_eq!(id, Identity::Linux(1, 2));
        assert_eq!(id.native(), cfg!(target_os = "linux"));
        assert_eq!(serde_json::to_string(&id).unwrap(), "[1,2]");
        for other in [
            Identity::MacOS(1, 2),
            Identity::Windows {
                volume: 1,
                file_id: 2u128.to_le_bytes(),
            },
        ] {
            let restored: Identity =
                serde_json::from_str(&serde_json::to_string(&other).unwrap()).unwrap();
            assert_eq!(restored, other);
            assert_ne!(id, restored);
        }
    }

    #[test]
    fn browsing_reports_capabilities_and_filters_directories() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("folder")).unwrap();
        fs::write(root.path().join("data"), b"1234").unwrap();
        let list = crate::local::desktop(root.path(), true, |_| {}).unwrap();
        assert_eq!(list.entries.len(), 2);
        assert_eq!(list.entries[1].size, Some(4));
        assert_eq!(list.local_id.is_some(), require_transfer().is_ok());
        assert_eq!(
            crate::local::directories(None, root.path()).unwrap(),
            ["folder"]
        );
    }

    #[cfg(unix)]
    #[test]
    fn pinned_commit_is_exclusive_and_never_retargets_a_swapped_parent() {
        use std::io::Write;
        let root = tempfile::tempdir().unwrap();
        let base = root.path().canonicalize().unwrap();
        let path = base.join("original");
        let moved = base.join("moved");
        fs::create_dir(&path).unwrap();
        let dir = pin(&path).unwrap();
        let temp = OsStr::new(".part");
        let dest = OsStr::new("final");
        let mut output = dir.create(temp).unwrap();
        output.write_all(b"new").unwrap();
        assert_eq!(
            dir.stat(temp).unwrap(),
            Entry::new(temp.to_owned(), &output.metadata().unwrap())
        );
        drop(output);
        fs::write(path.join(dest), b"existing").unwrap();
        assert_eq!(
            dir.commit(temp, dest, false).unwrap_err().kind(),
            std::io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(path.join(dest)).unwrap(), b"existing");
        fs::rename(&path, &moved).unwrap();
        fs::create_dir(&path).unwrap();
        assert_ne!(
            dir.identity().unwrap(),
            pin(&path).unwrap().identity().unwrap()
        );
        dir.commit(temp, dest, true).unwrap();
        assert_eq!(fs::read(moved.join(dest)).unwrap(), b"new");
        assert!(!path.join(dest).exists());
        assert!(!moved.join(temp).exists());
        dir.create(temp).unwrap();
        dir.commit(temp, OsStr::new("fresh"), false).unwrap();
        assert!(moved.join("fresh").is_file());
    }

    #[cfg(unix)]
    #[test]
    fn no_links_or_multicomponent_names_in_transfer_operations() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let base = root.path().canonicalize().unwrap();
        fs::create_dir_all(base.join("real/sub")).unwrap();
        symlink("real", base.join("alias")).unwrap();
        assert!(pin(&base.join("alias/sub")).is_err());
        let dir = pin(&base).unwrap();
        assert!(dir.children(OsStr::new("alias")).is_err());
        assert!(dir.open(OsStr::new("alias")).is_err());
        for bad in ["..", ".", "../x", "real/x", "/x", ""] {
            assert!(dir.stat(OsStr::new(bad)).is_err());
        }
        assert!(read_config(&base.join("alias")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn state_lock_releases_even_with_a_duplicated_descriptor() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("private");
        let acquire = || PrivateLock::acquire(&dir, ".lock", "busy");
        let lock = acquire().unwrap();
        let _duplicate = lock.0.try_clone().unwrap();
        assert!(acquire().is_err());
        drop(lock);
        let _reopened = acquire().unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn preview_denies_unprotected_writes() {
        let root = tempfile::tempdir().unwrap();
        assert!(pin(root.path()).is_err());
        assert!(PrivateLock::acquire(root.path(), ".lock", "busy").is_err());
        assert!(fs::read_dir(root.path()).unwrap().next().is_none());
        assert!(display_available());
    }
}
