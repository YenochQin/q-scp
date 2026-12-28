//! The instance lock, atomic updates and cleanup all refer to the same directory.
use super::{Identity, Names, Pinned, private_dir, temporary_name};
use std::{
    ffi::OsStr,
    fs::File,
    io::{Error, Result, Write},
    path::{Path, PathBuf},
};

pub(super) trait PrivateDirectory: Pinned + Send {
    fn lock_file(&self, name: &OsStr) -> Result<File>;
    fn file_identity(&self, file: &File) -> Result<Identity>;
    fn names(&self) -> Result<Names>;
    fn sync(&self) -> Result<()>;
}

pub struct PrivateLock {
    lock: File,
    lock_name: String,
    dir: Box<dyn PrivateDirectory>,
    path: PathBuf,
}

impl PrivateLock {
    pub fn acquire(path: &Path, name: &str, busy: &'static str) -> Result<Self> {
        let dir = private_dir(path, true)?;
        let lock = dir.lock_file(name.as_ref())?;
        lock.try_lock().map_err(|e| match e {
            std::fs::TryLockError::WouldBlock => Error::other(busy),
            std::fs::TryLockError::Error(e) => e,
        })?;
        Ok(Self {
            lock,
            lock_name: name.to_owned(),
            dir,
            path: path.into(),
        })
    }

    fn recheck(&self) -> Result<()> {
        if private_dir(&self.path, false)?.identity()? != self.dir.identity()? {
            return Err(Error::other(tr!(
                "私有目录已更换，请重新启动",
                "Private directory replaced. Restart q-scp."
            )));
        }
        if self.dir.stat(self.lock_name.as_ref())?.id != Some(self.dir.file_identity(&self.lock)?) {
            return Err(Error::other(tr!(
                "锁文件已更换，请重新启动",
                "Lock file replaced. Restart q-scp."
            )));
        }
        Ok(())
    }

    pub fn names(&self) -> Result<Names> {
        self.dir.names()
    }
    pub fn open(&self, name: &str) -> Result<File> {
        self.dir.open(name.as_ref())
    }

    pub fn remove(&self, name: &str) -> Result<()> {
        self.recheck()?;
        self.dir.remove_temp(name.as_ref())?;
        self.dir.sync()
    }

    pub fn save(&self, name: &str, data: &[u8], replace: bool) -> Result<()> {
        self.recheck()?;
        let temp = temporary_name()?;
        let mut file = self.dir.create(&temp)?;
        let id = self.dir.file_identity(&file)?;
        let owned = || {
            self.dir
                .stat(&temp)
                .is_ok_and(|e| e.id.as_ref() == Some(&id))
        };
        let write = (|| {
            file.write_all(data)?;
            file.sync_all()?;
            self.recheck()?;
            if !owned() {
                return Err(Error::other(tr!(
                    "私有临时文件已更换",
                    "Private temporary file replaced"
                )));
            }
            self.dir.commit(&temp, name.as_ref(), replace)
        })();
        if write.is_err() && owned() {
            let _ = self.dir.remove_temp(&temp);
        }
        write?;
        self.dir.sync()
    }

    #[cfg(all(test, unix))]
    pub(super) fn duplicate(&self) -> Result<File> {
        self.lock.try_clone()
    }
}

impl Drop for PrivateLock {
    fn drop(&mut self) {
        // A concurrent fork may retain a descriptor until exec.
        let _ = self.lock.unlock();
    }
}
