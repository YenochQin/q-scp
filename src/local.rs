//! Isolated Linux directories for M1. UI paths are absolute within one root.
use rustix::fs::{self as sys, Mode, OFlags, RenameFlags, ResolveFlags};
use std::{
    ffi::{OsStr, OsString},
    fs::{self, File, Metadata},
    io::{self, Error, ErrorKind},
    os::{
        fd::AsRawFd,
        unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Component, Path, PathBuf},
    sync::Arc,
};

#[derive(Clone, Debug)]
pub struct Root(Arc<File>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Directory,
    File,
    Unsupported,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Identity(u64, u64);

impl From<&Metadata> for Identity {
    fn from(m: &Metadata) -> Self {
        Self(m.dev(), m.ino())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: OsString,
    pub kind: Kind,
    pub size: u64,
    modified: (i64, i64),
    id: Identity,
}

impl Entry {
    fn new(name: OsString, m: &Metadata) -> Self {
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
            size: m.len(),
            modified: (m.mtime(), m.mtime_nsec()),
            id: m.into(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Location {
    root: Root,
    pub path: PathBuf,
    id: Identity,
}

#[derive(Debug)]
pub struct Listing {
    pub location: Location,
    pub entries: Vec<Entry>,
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

    fn directory(&self, path: &Path) -> io::Result<File> {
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

    pub fn list(&self, path: &Path, hidden: bool) -> io::Result<Listing> {
        let dir = self.directory(path)?;
        let location = Location {
            root: self.clone(),
            path: path.to_owned(),
            id: (&dir.metadata()?).into(),
        };
        let mut entries = Vec::new();
        for item in fs::read_dir(proc_path(&dir))? {
            let item = item?;
            let name = item.file_name();
            if hidden || !name.as_encoded_bytes().starts_with(b".") {
                entries.push(Entry::new(name, &item.metadata()?));
            }
        }
        entries.sort_unstable_by(|a, b| {
            (a.kind != Kind::Directory, &a.name).cmp(&(b.kind != Kind::Directory, &b.name))
        });
        Ok(Listing { location, entries })
    }
}

impl Location {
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
    if entry.kind == Kind::Unsupported {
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
        if io::copy(&mut source, &mut out)? != entry.size {
            return Err(Error::other("源长度已变动"));
        }
        out.sync_all()?;
    }
    unchanged(&source)
}
