//! Shared view data. Only isolated demo listings carry writable locations.
use crate::local::Location;
use std::{
    ffi::{OsStr, OsString},
    fs::Metadata,
    io::{self, Error},
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Directory,
    File,
    Link,
    Unknown,
    Unsupported,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity(u64, u64);

impl From<&Metadata> for Identity {
    fn from(m: &Metadata) -> Self {
        Self(m.dev(), m.ino())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: OsString,
    pub kind: Kind,
    pub size: Option<u64>,
    modified: Option<(i64, i64)>,
    id: Option<Identity>,
}

impl Entry {
    pub fn remote(name: OsString, kind: Kind, size: Option<u64>, modified: Option<u32>) -> Self {
        Self {
            name,
            kind,
            size,
            modified: modified.map(|t| (t.into(), 0)),
            id: None,
        }
    }

    pub fn new(name: OsString, m: &Metadata) -> Self {
        let kind = if m.is_dir() {
            Kind::Directory
        } else if m.is_file() {
            Kind::File
        } else {
            Kind::Unsupported
        };
        Self {
            name,
            kind,
            size: Some(m.len()),
            modified: Some((m.mtime(), m.mtime_nsec())),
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
    pub fn new(path: PathBuf, mut entries: Vec<Entry>, location: Option<Location>) -> Self {
        entries.sort_unstable_by(|a, b| {
            (a.kind != Kind::Directory, &a.name).cmp(&(b.kind != Kind::Directory, &b.name))
        });
        Self {
            path,
            entries,
            partial: false,
            location,
        }
    }
}
