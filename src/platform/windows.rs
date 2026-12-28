//! Windows preview: never manufacture directory IDs or emulate no-replace with a preflight check.
use super::Pinned;
use crate::directory::{Entry, Identity, Kind};
use std::{
    ffi::OsString,
    fs::{self, File, Metadata},
    io::{Error, ErrorKind, Result},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x00200000;

fn unsupported() -> Error {
    Error::new(
        ErrorKind::Unsupported,
        tr!(
            "Windows 安全写入尚未启用，当前仅支持浏览",
            "Safe writes on Windows are unavailable. Browsing only."
        ),
    )
}
fn reparse(m: &Metadata) -> bool {
    m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}
impl Entry {
    pub fn new(name: OsString, m: &Metadata) -> Self {
        let kind = if reparse(m) {
            Kind::Unsupported
        } else if m.is_dir() {
            Kind::Directory
        } else if m.is_file() {
            Kind::File
        } else {
            Kind::Unsupported
        };
        let modified = m
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|t| (t.as_secs() as i64, i64::from(t.subsec_nanos())));
        Self {
            name,
            kind,
            size: Some(m.len()),
            modified,
            mode: None,
            id: None,
        }
    }
}

pub struct Directory(PathBuf);
impl Directory {
    pub fn browse(path: &Path) -> Result<Self> {
        if reparse(&fs::symlink_metadata(path)?) {
            return Err(Error::other(tr!(
                "暂不浏览重解析点",
                "Cannot browse reparse points"
            )));
        }
        Ok(Self(path.to_owned()))
    }
    pub fn entries(&self) -> Result<impl Iterator<Item = Result<Entry>>> {
        Ok(fs::read_dir(&self.0)?.map(|e| {
            let e = e?;
            Ok(Entry::new(e.file_name(), &e.metadata()?))
        }))
    }
    pub fn local_id(&self) -> Result<Option<Identity>> {
        Ok(None)
    }
}
pub fn legacy_preferences(_: &Path) -> Result<Option<File>> {
    Ok(None)
}
pub fn read_config(path: &Path) -> Result<File> {
    let f = File::options()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    if reparse(&f.metadata()?) {
        return Err(Error::other(tr!(
            "不读取重解析点",
            "Cannot read reparse points"
        )));
    }
    Ok(f)
}
pub fn pin(_: &Path) -> Result<Box<dyn Pinned>> {
    Err(unsupported())
}
pub fn set_mode(_: &File, _: u16) -> Result<()> {
    Err(unsupported())
}
pub(super) fn private_dir(_: &Path, _: bool) -> Result<Box<dyn super::private::PrivateDirectory>> {
    Err(unsupported())
}
