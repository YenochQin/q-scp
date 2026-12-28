//! Demo roots are capabilities. All operations below a root use descriptors,
//! including staging, publishing and cleanup. No /proc or pathname fallback.
use super::{Directory, Pinned};
use crate::{
    directory::{Entry, Identity, Kind, display},
    local::Location,
};
use rustix::fs::{self as sys, AtFlags, Mode, OFlags};
use std::{
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::{self, Error, ErrorKind},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone, Debug)]
pub struct Root(Arc<RootHandle>);

#[derive(Debug)]
struct RootHandle {
    path: PathBuf,
    file: File,
}

#[cfg(target_os = "linux")]
fn beneath(parent: &File, relative: &Path, flags: OFlags) -> io::Result<File> {
    use sys::ResolveFlags;
    Ok(sys::openat2(
        parent,
        relative,
        flags,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
    )?
    .into())
}

// Each openat receives only one normal component. Compare the opened object,
// not a preceding pathname stat. Ordinary desktop transfers may cross volumes.
#[cfg(any(target_os = "macos", test))]
fn walk(parent: &File, relative: &Path, flags: OFlags) -> io::Result<File> {
    use std::{os::unix::fs::MetadataExt, path::Component};
    let device = parent.metadata()?.dev();
    let mut dir = parent.try_clone()?;
    let mut parts = relative.components().peekable();
    while let Some(part) = parts.next() {
        let name = match part {
            Component::Normal(name) => name,
            Component::CurDir => continue,
            _ => {
                return Err(Error::other(tr!(
                    "禁止越出测试根目录",
                    "Cannot leave the demo root"
                )));
            }
        };
        let mode = if parts.peek().is_some() {
            super::READ_DIR
        } else {
            flags
        };
        dir = sys::openat(&dir, name, mode | OFlags::NOFOLLOW, Mode::empty())?.into();
        if dir.metadata()?.dev() != device {
            return Err(Error::other(tr!(
                "测试目录内禁止跨越挂载点",
                "Cannot cross mounts in demo mode"
            )));
        }
    }
    Ok(dir)
}
#[cfg(target_os = "macos")]
use walk as beneath;

fn open(parent: &File, path: &Path, directory: bool) -> io::Result<File> {
    let flags = if directory {
        super::READ_DIR
    } else {
        OFlags::CLOEXEC | OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW
    };
    beneath(parent, path, flags)
}

impl Root {
    fn new(path: &Path) -> io::Result<Self> {
        let path = path.canonicalize()?;
        let file = super::open_strict(&path)?;
        Ok(Self(Arc::new(RootHandle { path, file })))
    }

    fn contains(&self, other: &Self) -> io::Result<bool> {
        // Case and Unicode aliases can defeat lexical starts_with on APFS.
        let id = Identity::from(&self.0.file.metadata()?);
        for ancestor in other.0.path.ancestors() {
            if Identity::from(&fs::symlink_metadata(ancestor)?) == id {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn pair(left: &Path, right: &Path) -> io::Result<[Self; 2]> {
        let a = Self::new(left)?;
        let b = Self::new(right)?;
        if a.contains(&b)? || b.contains(&a)? {
            return Err(Error::other(tr!(
                "测试目录不能相同或嵌套",
                "Demo roots must be separate and cannot be nested"
            )));
        }
        Ok([a, b])
    }

    pub(crate) fn directory(&self, path: &Path) -> io::Result<Directory> {
        let relative = path.strip_prefix("/").map_err(Error::other)?;
        let current = super::open_strict(&self.0.path)?;
        if Identity::from(&current.metadata()?) != Identity::from(&self.0.file.metadata()?) {
            return Err(Error::other(tr!(
                "测试根目录已更换，请重新打开",
                "Demo root replaced. Reopen it."
            )));
        }
        if relative.as_os_str().is_empty() {
            return Ok(Directory(current));
        }
        open(&self.0.file, relative, true).map(Directory)
    }
}

/// Only roll back objects we created. A substituted path or a foreign child
/// must never turn a failed copy into a recursive deletion of unrelated data.
struct Staged {
    name: OsString,
    id: Identity,
    children: Option<Vec<Staged>>,
}

impl Staged {
    fn verify(&self, parent: &Directory) -> io::Result<()> {
        if parent.stat(&self.name)?.id.as_ref() != Some(&self.id) {
            return Err(Error::other(tr!(
                "暂存项已变动，停止操作",
                "Staged item changed. Operation stopped."
            )));
        }
        Ok(())
    }

    fn cleanup(&self, parent: &Directory) -> io::Result<()> {
        self.verify(parent)?;
        if let Some(children) = &self.children {
            let dir = Directory(open(&parent.0, self.name.as_ref(), true)?);
            if dir.identity()? != self.id {
                return Err(Error::other(tr!(
                    "暂存目录已更换",
                    "Staging directory replaced"
                )));
            }
            for child in children {
                child.cleanup(&dir)?;
            }
            self.verify(parent)?;
            sys::unlinkat(&parent.0, &self.name, AtFlags::REMOVEDIR)?;
        } else {
            parent.remove_temp(&self.name)?;
        }
        Ok(())
    }
}

pub(crate) fn copy(source: &Location, destination: &Location, entry: &Entry) -> io::Result<()> {
    let from = source.reopen()?;
    let to = destination.reopen()?;
    match to.stat(&entry.name) {
        Ok(_) => {
            return Err(Error::new(
                ErrorKind::AlreadyExists,
                tr!(
                    "目标已存在，未覆盖",
                    "Destination already exists. No changes made."
                ),
            ));
        }
        Err(e) if e.kind() == ErrorKind::NotFound => (),
        Err(e) => return Err(e),
    }
    let name = super::temporary_name()?;
    let mut staged = Vec::new();
    let result = (|| {
        copy_item(&from, entry, &to, &name, 0, &mut staged)?;
        source.reopen()?;
        destination.reopen()?;
        staged[0].verify(&to)?;
        to.commit(&name, &entry.name, false)
    })();
    if let Err(err) = result {
        if let Some(item) = staged.first()
            && let Err(cleanup) = item.cleanup(&to)
        {
            return Err(Error::other(trf!(
                "{err} · 请检查暂存项 {} · {cleanup}",
                "{err} · Check staged item {} · {cleanup}",
                display(&name)
            )));
        }
        return Err(err);
    }
    Ok(())
}

fn copy_item(
    parent: &Directory,
    entry: &Entry,
    target: &Directory,
    name: &OsStr,
    depth: usize,
    created: &mut Vec<Staged>,
) -> io::Result<()> {
    if depth > 128 {
        return Err(Error::other(tr!(
            "超过原型的 128 层目录限制",
            "Demo directory depth exceeds 128 levels"
        )));
    }
    if !matches!(entry.kind, Kind::File | Kind::Directory) {
        return Err(Error::other(tr!(
            "原型不复制链接或特殊文件",
            "Demo mode cannot copy links or special files"
        )));
    }
    super::destination_name(&entry.name)?;
    let is_dir = entry.kind == Kind::Directory;
    let mut source = open(&parent.0, Path::new(&entry.name), is_dir)?;
    let unchanged = |file: &File| -> io::Result<()> {
        if Entry::new(entry.name.clone(), &file.metadata()?) != *entry {
            return Err(Error::other(tr!(
                "源已变动，请刷新",
                "Source changed. Refresh to continue."
            )));
        }
        Ok(())
    };
    unchanged(&source)?;
    if is_dir {
        target.mkdir(name)?;
        let out = Directory(open(&target.0, Path::new(name), true)?);
        created.push(Staged {
            name: name.to_owned(),
            id: out.identity()?,
            children: Some(vec![]),
        });
        let children = created.last_mut().unwrap().children.as_mut().unwrap();
        let dir = Directory(source);
        for item in dir.entries()? {
            let child = item?;
            copy_item(&dir, &child, &out, &child.name, depth + 1, children)
                .map_err(|e| Error::other(format!("{} / {e}", display(&child.name))))?;
        }
        source = dir.0;
    } else {
        let mut out = target.create(name)?;
        created.push(Staged {
            name: name.to_owned(),
            id: (&out.metadata()?).into(),
            children: None,
        });
        if Some(io::copy(&mut source, &mut out)?) != entry.size {
            return Err(Error::other(tr!("源长度已变动", "Source length changed")));
        }
        out.sync_all()?;
    }
    unchanged(&source)?;
    if parent.stat(&entry.name)? != *entry {
        return Err(Error::other(tr!("源路径已更换", "Source path replaced")));
    }
    Ok(())
}

pub fn scratch() -> io::Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .prefix("q-scp-demo-")
        .tempdir()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn component_walk_denies_parent_root_and_intermediate_links() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path().join("one/two")).unwrap();
        symlink("one", tmp.path().join("alias")).unwrap();
        let root = File::open(tmp.path()).unwrap();
        let via_walk = walk(&root, Path::new("one/two"), super::super::READ_DIR).unwrap();
        assert_eq!(
            Identity::from(&via_walk.metadata().unwrap()),
            Identity::from(&tmp.path().join("one/two").metadata().unwrap())
        );
        for path in ["../", "one/../two", "/one", "alias", "alias/two"] {
            assert!(
                walk(&root, Path::new(path), super::super::READ_DIR).is_err(),
                "{path}"
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn component_walk_rejects_an_intermediate_mount() {
        let root = File::open("/").unwrap();
        let err = walk(&root, Path::new("proc/sys"), super::super::READ_DIR).unwrap_err();
        assert!(err.to_string().contains("挂载"));
    }

    #[test]
    fn rollback_does_not_remove_a_replaced_staging_name() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = Directory::browse(tmp.path()).unwrap();
        let file = dir.create(OsStr::new("part")).unwrap();
        let item = Staged {
            name: "part".into(),
            id: (&file.metadata().unwrap()).into(),
            children: None,
        };
        fs::rename(tmp.path().join("part"), tmp.path().join("old")).unwrap();
        fs::write(tmp.path().join("part"), b"foreign").unwrap();
        assert!(item.cleanup(&dir).is_err());
        assert_eq!(fs::read(tmp.path().join("part")).unwrap(), b"foreign");
    }
}
