//! Without mount and root confinement the demo cannot grant a Root.
use crate::{directory::Entry, local::Location};
use std::{
    io::{Error, ErrorKind, Result},
    path::Path,
};

fn unavailable<T>() -> Result<T> {
    Err(Error::new(
        ErrorKind::Unsupported,
        tr!(
            "当前平台尚不支持隔离目录演示",
            "Isolated demo directories are unavailable on this platform"
        ),
    ))
}

#[derive(Clone, Debug)]
pub struct Root {
    _private: (),
}

impl Root {
    pub fn pair(_: &Path, _: &Path) -> Result<[Self; 2]> {
        unavailable()
    }
    pub(crate) fn directory(&self, _: &Path) -> Result<super::Directory> {
        unavailable()
    }
}

pub(crate) fn copy(source: &Location, destination: &Location, _: &Entry) -> Result<()> {
    source.reopen()?;
    destination.reopen()?;
    unavailable()
}
pub fn scratch() -> Result<tempfile::TempDir> {
    unavailable()
}
