//! Blocking workers use one bounded SFTP request at a time. Local names are
//! resolved relative to pinned directory descriptors, never through symlinks.
use crate::{directory::Entry, paths::Space, platform, remote::child_name};
use bytes::BytesMut;
use futures_util::StreamExt;
use openssh_sftp_client::{
    Error as SftpError, Sftp, UnixTimeStamp, error::SftpErrorKind, file, fs::ReadDir,
    metadata::MetaDataBuilder,
};
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io::{Error, ErrorKind, Read, Result, Write},
    path::{Path, PathBuf},
    pin::Pin,
    time::{Duration, UNIX_EPOCH},
};
use tokio::{runtime::Handle, time::timeout};

pub const BLOCK: usize = 128 * 1024;

fn rpc<T>(operation: impl Future<Output = std::result::Result<T, SftpError>>) -> Result<T> {
    Handle::current().block_on(async {
        match timeout(Duration::from_secs(30), operation).await {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(SftpError::SftpError(kind, _))) => Err(match kind {
                SftpErrorKind::NoSuchFile => Error::new(
                    ErrorKind::NotFound,
                    tr!("远端项目不存在", "Remote item not found"),
                ),
                SftpErrorKind::PermDenied => Error::new(
                    ErrorKind::PermissionDenied,
                    tr!("远端权限不足", "Remote permission denied"),
                ),
                SftpErrorKind::OpUnsupported => Error::new(
                    ErrorKind::Unsupported,
                    tr!("服务器不支持此操作", "Operation unsupported by server"),
                ),
                _ => Error::other(tr!(
                    "服务器拒绝操作，请检查同名项、空间、配额和权限",
                    "Server refused the operation. Check conflicts, space, quota and permissions."
                )),
            }),
            Ok(Err(SftpError::UnsupportedExtension(_))) => Err(Error::new(
                ErrorKind::Unsupported,
                tr!("服务器缺少所需扩展", "Required server extension missing"),
            )),
            Ok(Err(_)) => Err(Error::new(
                ErrorKind::ConnectionAborted,
                tr!("SFTP 连接中断", "SFTP disconnected"),
            )),
            Err(_) => Err(Error::new(
                ErrorKind::TimedOut,
                tr!("SFTP 请求超时", "SFTP request timed out"),
            )),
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

pub enum Folder<'a> {
    Local(Box<dyn platform::Pinned>),
    Remote(&'a Sftp, PathBuf),
}

impl<'a> Side<'a> {
    pub fn folder(self, path: &Path) -> Result<Folder<'a>> {
        match self {
            Self::Local => Ok(Folder::Local(platform::pin(path)?)),
            Self::Remote(s) => {
                let mut fs = s.fs();
                for part in Space::Sftp.ancestors(path)? {
                    let meta = rpc(fs.symlink_metadata(&part))?;
                    if !meta.file_type().is_some_and(|t| t.is_dir()) {
                        return Err(Error::other(tr!(
                            "远端父目录不是实际目录或包含符号链接",
                            "Remote parent is not a directory or contains a symbolic link"
                        )));
                    }
                }
                Ok(Folder::Remote(s, path.to_owned()))
            }
        }
    }
}

impl Folder<'_> {
    pub fn recheck(&self, path: &Path) -> Result<()> {
        match self {
            Self::Local(dir) if dir.identity()? != platform::pin(path)?.identity()? => Err(
                Error::other(tr!("本机目录已被替换", "Local directory replaced")),
            ),
            Self::Remote(s, _) => Side::Remote(s).folder(path).map(drop),
            _ => Ok(()),
        }
    }

    pub fn stat(&self, name: &OsStr) -> Result<Option<Entry>> {
        let result = match self {
            Self::Remote(s, base) => rpc(s.fs().symlink_metadata(Space::Sftp.join(base, name)))
                .map(|m| Entry::from_sftp(name, m)),
            Self::Local(dir) => dir.stat(name),
        };
        match result {
            Ok(e) => Ok(Some(e)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn children(&self, name: &OsStr) -> Result<Children> {
        match self {
            Self::Local(dir) => dir.children(name).map(Children::Local),
            Self::Remote(s, base) => Ok(Children::Remote(Box::pin(
                rpc(s.fs().open_dir(Space::Sftp.join(base, name)))?.read_dir(),
            ))),
        }
    }

    pub fn mkdir(&self, name: &OsStr) -> Result<()> {
        match self {
            Self::Local(dir) => dir.mkdir(name),
            Self::Remote(s, base) => rpc(s
                .fs()
                .dir_builder()
                .permissions(0o700u16.into())
                .create(Space::Sftp.join(base, name))),
        }
    }
    pub fn read_link(&self, name: &OsStr) -> Result<PathBuf> {
        match self {
            Self::Local(dir) => dir.read_link(name),
            Self::Remote(s, base) => rpc(s.fs().read_link(Space::Sftp.join(base, name))),
        }
    }
    pub fn symlink(&self, target: &Path, name: &OsStr) -> Result<()> {
        match self {
            Self::Local(dir) => dir.symlink(target, name),
            Self::Remote(s, base) => rpc(s.fs().symlink(target, Space::Sftp.join(base, name))),
        }
    }
    pub fn open(&self, name: &OsStr) -> Result<Stream> {
        match self {
            Self::Local(dir) => dir.open(name).map(Stream::Local),
            Self::Remote(s, base) => Ok(Stream::Remote(
                rpc(s.open(Space::Sftp.join(base, name)))?,
                s.support_fsync(),
            )),
        }
    }
    pub fn create(&self, name: &OsStr) -> Result<Stream> {
        match self {
            Self::Local(dir) => dir.create(name).map(Stream::Local),
            Self::Remote(s, base) => Ok(Stream::Remote(
                rpc(s
                    .options()
                    .read(true)
                    .write(true)
                    .create_new(true)
                    .open(Space::Sftp.join(base, name)))?,
                s.support_fsync(),
            )),
        }
    }
    pub fn remove_temp(&self, name: &OsStr) -> Result<()> {
        match self {
            Self::Local(dir) => dir.remove_temp(name),
            Self::Remote(s, base) => rpc(s.fs().remove_file(Space::Sftp.join(base, name))),
        }
    }

    // Returns true when the hard-link commit left a temporary name to remove.
    pub fn commit(&self, temp: &OsStr, name: &OsStr, replace: bool) -> Result<bool> {
        let (s, base) = match self {
            Self::Local(dir) => return dir.commit(temp, name, replace).map(|_| false),
            Self::Remote(s, base) => (s, base),
        };
        let from = Space::Sftp.join(base, temp);
        let to = Space::Sftp.join(base, name);
        if !replace && s.support_hardlink() {
            rpc(s.fs().hard_link(from, to))?;
            return Ok(true);
        } else if replace == s.support_posix_rename() {
            // The library picks the POSIX extension automatically when offered.
            // Otherwise SFTP v3 RENAME must fail if the target already exists.
            rpc(s.fs().rename(from, to))?;
        } else {
            return Err(Error::other(tr!(
                "服务器缺少安全提交所需的重命名或硬链接扩展",
                "Server lacks the rename or hard-link extension required for safe commit"
            )));
        }
        Ok(false)
    }
}

pub enum Children {
    Local(platform::Names),
    Remote(Pin<Box<ReadDir>>),
}
impl Children {
    pub fn next(&mut self) -> Result<Option<OsString>> {
        loop {
            let name = match self {
                Self::Local(dir) => {
                    return dir.next().transpose();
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
                    platform::set_mode(f, mode)?;
                }
                Ok(())
            }
            Self::Remote(f, _) => {
                let mut attrs = MetaDataBuilder::new();
                if let Some(mode) = src.mode {
                    attrs.permissions(mode.into());
                }
                if let Some(t) = time {
                    let stamp = UnixTimeStamp::new(t).map_err(|_| {
                        Error::other(tr!(
                            "时间戳超出 SFTP 范围",
                            "Timestamp outside the SFTP range"
                        ))
                    })?;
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
