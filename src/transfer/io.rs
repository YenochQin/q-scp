//! Blocking workers use one bounded SFTP request at a time. Local names are
//! resolved relative to pinned directory descriptors, never through symlinks.
use crate::{
    directory::{Entry, Identity},
    remote::child_name,
};
use bytes::BytesMut;
use futures_util::StreamExt;
use openssh_sftp_client::{
    Error as SftpError, Sftp, UnixTimeStamp, error::SftpErrorKind, file, fs::ReadDir,
    metadata::MetaDataBuilder,
};
use rustix::fs::{self as sys, Mode, OFlags, RenameFlags, ResolveFlags};
use std::{
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::{Error, ErrorKind, Read, Result, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    pin::Pin,
    time::{Duration, UNIX_EPOCH},
};
use tokio::{runtime::Handle, time::timeout};

pub const BLOCK: usize = 128 * 1024;

pub(super) fn rpc<T>(
    operation: impl Future<Output = std::result::Result<T, SftpError>>,
) -> Result<T> {
    Handle::current().block_on(async {
        match timeout(Duration::from_secs(30), operation).await {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(SftpError::SftpError(kind, _))) => Err(match kind {
                SftpErrorKind::NoSuchFile => Error::new(ErrorKind::NotFound, "远端项目不存在"),
                SftpErrorKind::PermDenied => {
                    Error::new(ErrorKind::PermissionDenied, "远端权限不足")
                }
                SftpErrorKind::OpUnsupported => {
                    Error::new(ErrorKind::Unsupported, "服务器不支持此操作")
                }
                _ => Error::other("服务器拒绝操作，请检查同名项、空间、配额和权限"),
            }),
            Ok(Err(SftpError::UnsupportedExtension(_))) => {
                Err(Error::new(ErrorKind::Unsupported, "服务器缺少所需扩展"))
            }
            Ok(Err(_)) => Err(Error::new(ErrorKind::ConnectionAborted, "SFTP 连接中断")),
            Err(_) => Err(Error::new(ErrorKind::TimedOut, "SFTP 请求超时")),
        }
    })
}

pub fn uncertain(e: &Error) -> bool {
    matches!(e.kind(), ErrorKind::ConnectionAborted | ErrorKind::TimedOut)
}

#[derive(Clone, Copy)]
pub enum Side<'a> {
    Local,
    Remote(&'a Sftp),
}

pub struct Folder<'a> {
    pub side: Side<'a>,
    base: PathBuf,
    pin: Option<File>,
}

pub fn local_dir(path: &Path) -> Result<File> {
    Ok(sys::openat2(
        sys::CWD,
        path,
        OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::PATH,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?
    .into())
}

impl<'a> Side<'a> {
    pub fn folder(self, path: &Path) -> Result<Folder<'a>> {
        match self {
            Self::Local => {
                let dir = local_dir(path)?;
                Ok(Folder {
                    side: self,
                    base: format!("/proc/self/fd/{}", dir.as_raw_fd()).into(),
                    pin: Some(dir),
                })
            }
            Self::Remote(s) => {
                let mut fs = s.fs();
                let mut part = PathBuf::from("/");
                for component in path.iter().skip(1) {
                    part.push(component);
                    let meta = rpc(fs.symlink_metadata(&part))?;
                    if !meta.file_type().is_some_and(|t| t.is_dir()) {
                        return Err(Error::other("远端父目录不是实际目录或包含符号链接"));
                    }
                }
                Ok(Folder {
                    side: self,
                    base: path.to_owned(),
                    pin: None,
                })
            }
        }
    }
}

impl Folder<'_> {
    pub fn recheck(&self, path: &Path) -> Result<()> {
        let current = self.side.folder(path)?;
        if let (Some(pinned), Some(now)) = (&self.pin, &current.pin)
            && Identity::from(&pinned.metadata()?) != Identity::from(&now.metadata()?)
        {
            return Err(Error::other("本机目录已被替换"));
        }
        Ok(())
    }

    pub fn stat(&self, name: &OsStr) -> Result<Option<Entry>> {
        let path = self.base.join(name);
        let result = match self.side {
            Side::Remote(s) => {
                rpc(s.fs().symlink_metadata(path)).map(|m| Entry::from_sftp(name, m))
            }
            Side::Local => fs::symlink_metadata(path).map(|m| Entry::new(name.to_owned(), &m)),
        };
        match result {
            Ok(e) => Ok(Some(e)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn children(&self, name: &OsStr) -> Result<Children> {
        let path = self.base.join(name);
        match self.side {
            Side::Remote(s) => Ok(Children::Remote(Box::pin(
                rpc(s.fs().open_dir(path))?.read_dir(),
            ))),
            Side::Local => {
                let file = sys::openat(
                    self.pin.as_ref().unwrap(),
                    name,
                    OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                    Mode::empty(),
                )?;
                Ok(Children::Local(fs::read_dir(format!(
                    "/proc/self/fd/{}",
                    file.as_raw_fd()
                ))?))
            }
        }
    }

    pub fn mkdir(&self, name: &OsStr) -> Result<()> {
        let path = self.base.join(name);
        match self.side {
            Side::Local => fs::DirBuilder::new().mode(0o700).create(path),
            Side::Remote(s) => rpc(s
                .fs()
                .dir_builder()
                .permissions(0o700u16.into())
                .create(path)),
        }
    }
    pub fn read_link(&self, name: &OsStr) -> Result<PathBuf> {
        let path = self.base.join(name);
        match self.side {
            Side::Local => fs::read_link(path),
            Side::Remote(s) => rpc(s.fs().read_link(path)),
        }
    }
    pub fn symlink(&self, target: &Path, name: &OsStr) -> Result<()> {
        let path = self.base.join(name);
        match self.side {
            Side::Local => std::os::unix::fs::symlink(target, path),
            Side::Remote(s) => rpc(s.fs().symlink(target, path)),
        }
    }
    pub fn open(&self, name: &OsStr) -> Result<Stream> {
        let path = self.base.join(name);
        match self.side {
            Side::Local => Ok(Stream::Local(
                File::options()
                    .read(true)
                    .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
                    .open(path)?,
            )),
            Side::Remote(s) => Ok(Stream::Remote(rpc(s.open(path))?, s.support_fsync())),
        }
    }
    pub fn create(&self, name: &OsStr) -> Result<Stream> {
        let path = self.base.join(name);
        match self.side {
            Side::Local => Ok(Stream::Local(
                File::options()
                    .create_new(true)
                    .write(true)
                    .mode(0o600)
                    .open(path)?,
            )),
            Side::Remote(s) => Ok(Stream::Remote(
                rpc(s
                    .options()
                    .read(true)
                    .write(true)
                    .create_new(true)
                    .open(path))?,
                s.support_fsync(),
            )),
        }
    }
    pub fn remove_temp(&self, name: &OsStr) -> Result<()> {
        let path = self.base.join(name);
        match self.side {
            Side::Local => fs::remove_file(path),
            Side::Remote(s) => rpc(s.fs().remove_file(path)),
        }
    }

    // Returns true when the hard-link commit left a temporary name to remove.
    pub fn commit(&self, temp: &OsStr, name: &OsStr, replace: bool) -> Result<bool> {
        self.commit_from(self, temp, name, replace)
    }
    pub fn verify_mapping(&self, path: &Path) -> Result<()> {
        if let Side::Remote(s) = self.side
            && rpc(s.fs().canonicalize(path))? != path
        {
            return Err(Error::other("远端路径映射在传输期间变化"));
        }
        Ok(())
    }
    pub fn base(&self) -> &Path {
        &self.base
    }

    pub fn remove_empty(&self, name: &OsStr) -> Result<()> {
        let path = self.base.join(name);
        match self.side {
            Side::Local => fs::remove_dir(path),
            Side::Remote(s) => rpc(s.fs().remove_dir(path)),
        }
    }

    pub fn commit_from(
        &self,
        stage: &Folder<'_>,
        temp: &OsStr,
        name: &OsStr,
        replace: bool,
    ) -> Result<bool> {
        let from = stage.base.join(temp);
        let to = self.base.join(name);
        match self.side {
            Side::Local => {
                let flags = if replace {
                    RenameFlags::empty()
                } else {
                    RenameFlags::NOREPLACE
                };
                sys::renameat_with(sys::CWD, from, sys::CWD, to, flags)?;
            }
            Side::Remote(s) if !replace && s.support_hardlink() => {
                rpc(s.fs().hard_link(from, to))?;
                return Ok(true);
            }
            Side::Remote(s) if replace == s.support_posix_rename() => {
                // The library picks the POSIX extension automatically when offered.
                // Otherwise SFTP v3 RENAME must fail if the target already exists.
                rpc(s.fs().rename(from, to))?;
            }
            _ => return Err(Error::other("服务器缺少安全提交所需的重命名或硬链接扩展")),
        }
        Ok(false)
    }
}

pub enum Children {
    Local(fs::ReadDir),
    Remote(Pin<Box<ReadDir>>),
}
impl Children {
    pub fn next(&mut self) -> Result<Option<OsString>> {
        loop {
            let name = match self {
                Self::Local(dir) => {
                    return dir.next().map(|v| v.map(|e| e.file_name())).transpose();
                }
                Self::Remote(dir) => match rpc(async { dir.next().await.transpose() })? {
                    None => return Ok(None),
                    Some(item) => item.filename().as_os_str().to_owned(),
                },
            };
            if child_name(Path::new(&name))? {
                return Ok(Some(name));
            }
        }
    }
}

pub enum Stream {
    Local(File),
    Remote(file::File, bool),
}
impl Stream {
    pub fn stat(&mut self, name: &OsStr) -> Result<Entry> {
        match self {
            Self::Local(f) => Ok(Entry::new(name.to_owned(), &f.metadata()?)),
            Self::Remote(f, _) => Ok(Entry::from_sftp(name, rpc(f.metadata())?)),
        }
    }
    pub fn read(&mut self, buf: &mut BytesMut) -> Result<usize> {
        buf.clear();
        match self {
            Self::Local(f) => {
                buf.resize(BLOCK, 0);
                let n = f.read(buf)?;
                buf.truncate(n);
            }
            Self::Remote(f, _) => {
                if let Some(bytes) = rpc(f.read(BLOCK as u32, std::mem::take(buf)))? {
                    *buf = bytes;
                }
            }
        }
        Ok(buf.len())
    }

    pub fn write(&mut self, buf: &[u8]) -> Result<()> {
        match self {
            Self::Local(f) => f.write_all(buf),
            Self::Remote(f, _) => rpc(f.write_all(buf)),
        }
    }

    pub fn restrict(&mut self) -> Result<()> {
        if let Self::Remote(f, _) = self {
            rpc(f.set_permissions(0o600u16.into()))?;
        }
        Ok(())
    }

    pub fn sync(&mut self) -> Result<()> {
        match self {
            Self::Local(f) => f.sync_all(),
            Self::Remote(f, true) => rpc(f.sync_all()),
            Self::Remote(_, false) => Ok(()),
        }
    }
    pub fn attributes(&mut self, src: &Entry) -> Result<()> {
        let time = src.modified.and_then(|(s, n)| {
            u64::try_from(s)
                .ok()
                .map(|t| UNIX_EPOCH + Duration::new(t, n as u32))
        });
        match self {
            Self::Local(f) => {
                if let Some(t) = time {
                    f.set_modified(t)?;
                }
                if let Some(mode) = src.mode {
                    f.set_permissions(fs::Permissions::from_mode(mode.into()))?;
                }
                Ok(())
            }
            Self::Remote(f, _) => {
                let mut attrs = MetaDataBuilder::new();
                if let Some(mode) = src.mode {
                    attrs.permissions(mode.into());
                }
                if let Some(t) = time {
                    let stamp =
                        UnixTimeStamp::new(t).map_err(|_| Error::other("时间戳超出 SFTP 范围"))?;
                    attrs.time(stamp, stamp);
                }
                rpc(f.set_metadata(attrs.create()))
            }
        }
    }

    pub fn close(self) -> Result<()> {
        match self {
            Self::Local(_) => Ok(()),
            Self::Remote(f, _) => rpc(f.close()),
        }
    }
}
