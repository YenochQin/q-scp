//! Shared view data. Only isolated demo listings carry writable locations.
use crate::local::Location;
use std::{
    ffi::{OsStr, OsString},
    path::PathBuf,
};

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Directory,
    File,
    Link,
    Unknown,
    Unsupported,
}

pub use crate::platform::Identity;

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

impl Listing {
    pub fn find(&self, old: &Entry) -> Option<usize> {
        self.find_name(&old.name, old.kind)
    }

    pub fn find_name(&self, name: &OsStr, kind: Kind) -> Option<usize> {
        self.entries
            .binary_search_by(|e| {
                (e.kind != Kind::Directory, e.name.as_os_str())
                    .cmp(&(kind != Kind::Directory, name))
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
