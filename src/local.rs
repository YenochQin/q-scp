//! Listing policy is shared across native desktops and the isolated Unix demo.
use crate::{
    directory::{Entry, Identity, Kind, Listing},
    platform::{self, Directory},
};
pub use platform::demo::Root;
use std::{
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

#[derive(Clone, Debug)]
pub struct Location {
    root: Root,
    pub path: PathBuf,
    id: Identity,
}

impl Root {
    pub fn list(
        &self,
        path: &Path,
        hidden: bool,
        preview: impl FnOnce(Listing),
    ) -> io::Result<Listing> {
        let dir = self.directory(path)?;
        let location = Location {
            root: self.clone(),
            path: path.to_owned(),
            id: dir.local_id()?.ok_or_else(|| {
                io::Error::other(tr!("目录身份未知", "Unknown directory identity"))
            })?,
        };
        read_entries(path, &dir, hidden, Some(location), preview)
    }
}

impl Location {
    pub(crate) fn reopen(&self) -> io::Result<Directory> {
        let dir = self.root.directory(&self.path)?;
        if dir.local_id()?.as_ref() != Some(&self.id) {
            return Err(io::Error::other(tr!(
                "目录已更换，请刷新",
                "Directory replaced. Refresh to continue."
            )));
        }
        Ok(dir)
    }

    pub fn child(&self, entry: &Entry) -> Result<Self, &'static str> {
        Ok(Self {
            root: self.root.clone(),
            path: self.path.join(&entry.name),
            id: entry
                .id
                .clone()
                .ok_or(tr!("目录身份未知", "Unknown directory identity"))?,
        })
    }
}
#[derive(Debug)]
pub struct Batch {
    pub source: Location,
    pub destination: Location,
    pub entries: Vec<Entry>,
}

impl Batch {
    pub fn copy(&self, entry: &Entry) -> io::Result<()> {
        platform::demo::copy(&self.source, &self.destination, entry)
    }
}

pub fn desktop(path: &Path, hidden: bool, preview: impl FnOnce(Listing)) -> io::Result<Listing> {
    let dir = Directory::browse(path)?;
    let mut listing = read_entries(path, &dir, hidden, None, preview)?;
    listing.local_id = dir.local_id()?;
    Ok(listing)
}

fn read_entries(
    path: &Path,
    directory: &Directory,
    hidden: bool,
    location: Option<Location>,
    preview: impl FnOnce(Listing),
) -> io::Result<Listing> {
    let mut preview = Some(preview);
    let mut entries = Vec::new();
    for item in directory.entries()? {
        let entry = match item {
            Ok(entry) => entry,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        if hidden || !entry.name.as_encoded_bytes().starts_with(b".") {
            entries.push(entry);
            if entries.len() == 64
                && let Some(send) = preview.take()
            {
                let mut list = Listing::new(path.to_owned(), entries.clone(), location.clone());
                list.partial = true;
                send(list);
            }
        }
    }
    Ok(Listing::new(path.to_owned(), entries, location))
}

pub fn directories(root: Option<&Root>, path: &Path) -> io::Result<Vec<std::ffi::OsString>> {
    match root {
        Some(root) => directory_names(&root.directory(path)?),
        None => directory_names(&Directory::browse(path)?),
    }
}
fn directory_names(dir: &Directory) -> io::Result<Vec<std::ffi::OsString>> {
    let mut names = Vec::new();
    for item in dir.entries()? {
        match item {
            Ok(e) if e.kind == Kind::Directory => names.push(e.name),
            Ok(_) => (),
            Err(e) if e.kind() == ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
    }
    names.sort_unstable();
    Ok(names)
}
