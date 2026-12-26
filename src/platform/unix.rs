use super::{Names, Pinned};
use crate::directory::{Entry, Identity, Kind};
use rustix::fs::{self as sys, AtFlags, FileType, Mode, OFlags, RenameFlags};
use std::{
    ffi::{OsStr, OsString},
    fs::{self, File, Metadata},
    io::{Error, Result},
    os::unix::{
        ffi::OsStringExt,
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
};

fn identity(device: u64, inode: u64) -> Identity {
    #[cfg(target_os = "linux")]
    {
        Identity::Linux(device, inode)
    }
    #[cfg(target_os = "macos")]
    {
        Identity::MacOS(device, inode)
    }
}

impl From<&Metadata> for Identity {
    fn from(m: &Metadata) -> Self {
        identity(m.dev(), m.ino())
    }
}

impl Entry {
    pub fn new(name: OsString, m: &Metadata) -> Self {
        Self {
            name,
            kind: kind(FileType::from_raw_mode(m.mode() as _)),
            size: Some(m.len()),
            modified: Some((m.mtime(), m.mtime_nsec())),
            mode: Some((m.mode() & 0o777) as u16),
            id: Some(m.into()),
        }
    }
}

fn kind(t: FileType) -> Kind {
    match t {
        FileType::Directory => Kind::Directory,
        FileType::RegularFile => Kind::File,
        FileType::Symlink => Kind::Link,
        _ => Kind::Unsupported,
    }
}

fn names(file: &File) -> Result<Names> {
    let iter = sys::Dir::read_from(file)?.filter_map(|result| {
        let entry = match result {
            Ok(entry) => entry,
            Err(e) => return Some(Err(e.into())),
        };
        match entry.file_name().to_bytes() {
            b"." | b".." => None,
            raw => Some(Ok(OsString::from_vec(raw.to_vec()))),
        }
    });
    Ok(Box::new(iter))
}

pub struct Directory(pub(super) File);
const READ_DIR: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW);

impl Directory {
    pub fn browse(path: &Path) -> Result<Self> {
        Ok(Self(sys::open(path, READ_DIR, Mode::empty())?.into()))
    }
    pub fn entries(&self) -> Result<impl Iterator<Item = Result<Entry>> + '_> {
        Ok(names(&self.0)?.map(|n| self.stat(&n?)))
    }
    pub fn local_id(&self) -> Result<Option<Identity>> {
        self.identity().map(Some)
    }
}

pub fn pin(path: &Path) -> Result<Box<dyn Pinned>> {
    #[cfg(target_os = "linux")]
    let fd = sys::openat2(
        sys::CWD,
        path,
        OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::PATH,
        Mode::empty(),
        sys::ResolveFlags::NO_SYMLINKS,
    )?;
    #[cfg(target_os = "macos")]
    let fd = sys::open(path, READ_DIR | OFlags::NOFOLLOW_ANY, Mode::empty())?;
    Ok(Box::new(Directory(fd.into())))
}

fn leaf(name: &OsStr) -> Result<&OsStr> {
    if Path::new(name).file_name() != Some(name) {
        return Err(Error::other("本机操作只允许单个子项名称"));
    }
    Ok(name)
}

impl Pinned for Directory {
    fn identity(&self) -> Result<Identity> {
        Ok((&self.0.metadata()?).into())
    }
    fn stat(&self, name: &OsStr) -> Result<Entry> {
        let m = sys::statat(&self.0, leaf(name)?, AtFlags::SYMLINK_NOFOLLOW)?;
        Ok(Entry {
            name: name.to_owned(),
            kind: kind(FileType::from_raw_mode(m.st_mode)),
            size: Some(m.st_size as u64),
            modified: Some((m.st_mtime, m.st_mtime_nsec as i64)),
            mode: Some((m.st_mode & 0o777) as u16),
            id: Some(identity(m.st_dev as u64, m.st_ino)),
        })
    }
    fn children(&self, name: &OsStr) -> Result<Names> {
        let child = sys::openat(&self.0, leaf(name)?, READ_DIR, Mode::empty())?;
        names(&child.into())
    }
    fn mkdir(&self, name: &OsStr) -> Result<()> {
        Ok(sys::mkdirat(
            &self.0,
            leaf(name)?,
            Mode::from_raw_mode(0o700),
        )?)
    }
    fn read_link(&self, name: &OsStr) -> Result<PathBuf> {
        let raw = sys::readlinkat(&self.0, leaf(name)?, Vec::new())?;
        Ok(OsString::from_vec(raw.into_bytes()).into())
    }
    fn symlink(&self, target: &Path, name: &OsStr) -> Result<()> {
        Ok(sys::symlinkat(target, &self.0, leaf(name)?)?)
    }
    fn open(&self, name: &OsStr) -> Result<File> {
        Ok(sys::openat(
            &self.0,
            leaf(name)?,
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
            Mode::empty(),
        )?
        .into())
    }
    fn create(&self, name: &OsStr) -> Result<File> {
        Ok(sys::openat(
            &self.0,
            leaf(name)?,
            OFlags::WRONLY | OFlags::CLOEXEC | OFlags::CREATE | OFlags::EXCL,
            Mode::from_raw_mode(0o600),
        )?
        .into())
    }
    fn remove_temp(&self, name: &OsStr) -> Result<()> {
        Ok(sys::unlinkat(&self.0, leaf(name)?, AtFlags::empty())?)
    }
    fn commit(&self, temp: &OsStr, name: &OsStr, replace: bool) -> Result<()> {
        let (temp, name) = (leaf(temp)?, leaf(name)?);
        if replace {
            sys::renameat(&self.0, temp, &self.0, name)?;
        } else {
            sys::renameat_with(&self.0, temp, &self.0, name, RenameFlags::NOREPLACE)?;
        }
        Ok(())
    }
}

pub fn set_mode(file: &File, mode: u16) -> Result<()> {
    file.set_permissions(fs::Permissions::from_mode(mode.into()))
}

pub(super) fn lock_file(dir: &Path, name: &str) -> Result<File> {
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(dir)?;
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir()
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.permissions().mode() & 0o077 != 0
    {
        return Err(Error::other("目录需为当前用户私有目录（0700）"));
    }
    File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(OFlags::NOFOLLOW.bits() as i32)
        .open(dir.join(name))
}

pub fn read_config(path: &Path) -> Result<File> {
    File::options()
        .read(true)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
        .open(path)
}
pub fn sync_dir(path: &Path) -> Result<()> {
    File::open(path)?.sync_all()
}
