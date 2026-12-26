//! Shared view data. Only isolated demo listings carry writable locations.
use crate::local::Location;
use std::{
    ffi::{OsStr, OsString},
    fs::Metadata,
    io::{self, Error},
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
};

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Directory,
    File,
    Link,
    Unknown,
    Unsupported,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Identity(u64, u64);

impl From<&Metadata> for Identity {
    fn from(m: &Metadata) -> Self {
        Self(m.dev(), m.ino())
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: OsString,
    pub kind: Kind,
    pub size: Option<u64>,
    pub modified: Option<(i64, i64)>,
    pub mode: Option<u16>,
    pub(crate) id: Option<Identity>,
}

impl Entry {
    pub fn remote(name: OsString, kind: Kind, size: Option<u64>, modified: Option<u32>) -> Self {
        Self {
            name,
            kind,
            size,
            modified: modified.map(|t| (t.into(), 0)),
            mode: None,
            id: None,
        }
    }

    pub fn from_sftp(name: &OsStr, attr: openssh_sftp_client::metadata::MetaData) -> Self {
        let kind = match attr.file_type() {
            Some(t) if t.is_dir() => Kind::Directory,
            Some(t) if t.is_file() => Kind::File,
            Some(t) if t.is_symlink() => Kind::Link,
            Some(_) => Kind::Unsupported,
            None => Kind::Unknown,
        };
        let mut e = Self::remote(
            name.to_owned(),
            kind,
            attr.len(),
            attr.modified().map(|t| t.into_raw()),
        );
        e.mode = attr
            .permissions()
            .map(|m| (m.as_raw().bits() & 0o777) as u16);
        e
    }

    pub fn new(name: OsString, m: &Metadata) -> Self {
        let kind = if m.is_dir() {
            Kind::Directory
        } else if m.is_file() {
            Kind::File
        } else if m.is_symlink() {
            Kind::Link
        } else {
            Kind::Unsupported
        };
        Self {
            name,
            kind,
            size: Some(m.len()),
            modified: Some((m.mtime(), m.mtime_nsec())),
            mode: Some((m.mode() & 0o777) as u16),
            id: Some(m.into()),
        }
    }
}

#[derive(Debug)]
pub struct Listing {
    pub path: PathBuf,
    pub location: Option<Location>,
    pub entries: Vec<Entry>,
    pub partial: bool,
    pub local_id: Option<Identity>,
}

pub fn display(name: &OsStr) -> String {
    let mut out = String::new();
    for chunk in name.as_encoded_bytes().utf8_chunks() {
        for c in chunk.valid().chars() {
            if c.is_control() || c == '\\' {
                out.extend(c.escape_default());
            } else {
                out.push(c);
            }
        }
        for b in chunk.invalid() {
            out.push_str(&format!("\\x{b:02x}"));
        }
    }
    out
}

pub fn resolve(base: &Path, input: &str) -> io::Result<PathBuf> {
    if input.is_empty() {
        return Err(Error::other("请输入路径"));
    }
    let mut path = base.to_path_buf();
    for part in Path::new(input).components() {
        match part {
            Component::RootDir => path = "/".into(),
            Component::Normal(name) => path.push(name),
            Component::ParentDir => {
                path.pop();
            }
            Component::CurDir => (),
            Component::Prefix(_) => return Err(Error::other("路径无效")),
        }
    }
    Ok(path)
}

impl Listing {
    pub fn find(&self, old: &Entry) -> Option<usize> {
        self.entries
            .binary_search_by(|e| {
                (e.kind != Kind::Directory, &e.name).cmp(&(old.kind != Kind::Directory, &old.name))
            })
            .ok()
    }

    pub fn new(path: PathBuf, mut entries: Vec<Entry>, location: Option<Location>) -> Self {
        entries.sort_unstable_by(|a, b| {
            (a.kind != Kind::Directory, &a.name).cmp(&(b.kind != Kind::Directory, &b.name))
        });
        Self {
            path,
            entries,
            partial: false,
            local_id: None,
            location,
        }
    }
}
