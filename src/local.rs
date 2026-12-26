//! Native browsing and isolated demo copies use different directory capabilities.
use crate::directory::{Entry, Identity, Kind, Listing, display};
use rustix::fs::{self as sys, Mode, OFlags, RenameFlags, ResolveFlags};
use std::{
    fs::{self, File},
    io::{self, Error, ErrorKind},
    os::{
        fd::AsRawFd,
        unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone, Debug)]
pub struct Root(Arc<File>);

#[derive(Clone, Debug)]
pub struct Location {
    root: Root,
    pub path: PathBuf,
    id: Identity,
}

fn proc_path(file: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

fn open(parent: &File, relative: &Path, directory: bool) -> io::Result<File> {
    let mut flags = OFlags::CLOEXEC | OFlags::RDONLY | OFlags::NONBLOCK;
    if directory {
        flags |= OFlags::DIRECTORY;
    }
    Ok(sys::openat2(
        parent,
        relative,
        flags,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
    )?
    .into())
}

fn open_root(path: &Path) -> io::Result<File> {
    Ok(sys::open(
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?
    .into())
}

impl Root {
    pub fn pair(left: &Path, right: &Path) -> io::Result<[Self; 2]> {
        let a = left.canonicalize()?;
        let b = right.canonicalize()?;
        if a.starts_with(&b) || b.starts_with(&a) {
            return Err(Error::other("测试目录不能相同或嵌套"));
        }
        let pair = [
            Self(Arc::new(open_root(&a)?)),
            Self(Arc::new(open_root(&b)?)),
        ];
        let [l, r] = &pair;
        if Identity::from(&l.directory(Path::new("/"))?.metadata()?)
            == Identity::from(&r.directory(Path::new("/"))?.metadata()?)
        {
            return Err(Error::other("两个路径指向同一目录"));
        }
        Ok(pair)
    }

    pub(crate) fn directory(&self, path: &Path) -> io::Result<File> {
        let relative = path.strip_prefix("/").map_err(Error::other)?;
        open(
            &self.0,
            if relative.as_os_str().is_empty() {
                Path::new(".")
            } else {
                relative
            },
            true,
        )
    }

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
            id: (&dir.metadata()?).into(),
        };
        read_entries(path, &proc_path(&dir), hidden, Some(location), preview)
    }
}

pub fn desktop(path: &Path, hidden: bool, preview: impl FnOnce(Listing)) -> io::Result<Listing> {
    let dir = open_root(path)?;
    let mut listing = read_entries(path, &proc_path(&dir), hidden, None, preview)?;
    listing.local_id = Some((&dir.metadata()?).into());
    Ok(listing)
}

fn read_entries(
    path: &Path,
    directory: &Path,
    hidden: bool,
    location: Option<Location>,
    preview: impl FnOnce(Listing),
) -> io::Result<Listing> {
    let mut preview = Some(preview);
    let mut entries = Vec::new();
    for item in fs::read_dir(directory)? {
        let item = item?;
        let name = item.file_name();
        if hidden || !name.as_encoded_bytes().starts_with(b".") {
            match item.metadata() {
                Ok(meta) => entries.push(Entry::new(name, &meta)),
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            }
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

impl Location {
    pub fn child(&self, entry: &Entry) -> Result<Self, &'static str> {
        Ok(Self {
            root: self.root.clone(),
            path: self.path.join(&entry.name),
            id: entry.id.clone().ok_or("目录身份未知")?,
        })
    }
    fn reopen(&self) -> io::Result<File> {
        let f = self.root.directory(&self.path)?;
        if Identity::from(&f.metadata()?) != self.id {
            return Err(Error::other("目录已更换，请刷新"));
        }
        Ok(f)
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
        let from = self.source.reopen()?;
        let to = self.destination.reopen()?;
        let target = proc_path(&to);
        match fs::symlink_metadata(target.join(&entry.name)) {
            Ok(_) => return Err(Error::new(ErrorKind::AlreadyExists, "目标已存在，未覆盖")),
            Err(e) if e.kind() == ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        // Stage one entire top-level item. A failed copy cannot expose a partial final name.
        let stage = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .prefix(".q-scp-")
            .tempdir_in(target)?;
        let staged = stage.path().join("item");
        copy_item(&from, entry, &staged, 0)?;
        self.destination.reopen()?;
        sys::renameat_with(sys::CWD, &staged, &to, &entry.name, RenameFlags::NOREPLACE)?;
        Ok(())
    }
}

fn copy_item(parent: &File, entry: &Entry, target: &Path, depth: usize) -> io::Result<()> {
    if depth > 128 {
        return Err(Error::other("超过原型的 128 层目录限制"));
    }
    if !matches!(entry.kind, Kind::File | Kind::Directory) {
        return Err(Error::other("原型不复制链接或特殊文件"));
    }
    let mut source = open(
        parent,
        Path::new(&entry.name),
        entry.kind == Kind::Directory,
    )?;
    let unchanged = |file: &File| -> io::Result<()> {
        if Entry::new(entry.name.clone(), &file.metadata()?) != *entry {
            return Err(Error::other("源已变动，请刷新"));
        }
        Ok(())
    };
    unchanged(&source)?;
    if entry.kind == Kind::Directory {
        fs::DirBuilder::new().mode(0o700).create(target)?;
        for item in fs::read_dir(proc_path(&source))? {
            let item = item?;
            let child = Entry::new(item.file_name(), &item.metadata()?);
            copy_item(&source, &child, &target.join(&child.name), depth + 1)
                .map_err(|e| Error::other(format!("{} / {e}", display(&child.name))))?;
        }
    } else {
        let mut out = File::options()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(target)?;
        if Some(io::copy(&mut source, &mut out)?) != entry.size {
            return Err(Error::other("源长度已变动"));
        }
        out.sync_all()?;
    }
    unchanged(&source)
}

pub fn directories(root: Option<&Root>, path: &Path) -> io::Result<Vec<std::ffi::OsString>> {
    let dir = match root {
        Some(root) => root.directory(path)?,
        None => open_root(path)?,
    };
    let mut names = Vec::new();
    for item in fs::read_dir(proc_path(&dir))? {
        let item = item?;
        if item.file_type()?.is_dir() {
            names.push(item.file_name());
        }
    }
    names.sort_unstable();
    Ok(names)
}
