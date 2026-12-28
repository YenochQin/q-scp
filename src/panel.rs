use crate::directory::{Kind, Listing, display};
use crate::local::{self, Batch, Root};
use std::{
    collections::{BTreeSet, HashSet},
    io,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug)]
pub enum Move {
    Address,
    Reveal(std::ffi::OsString),
    Visit,
    Back,
    Forward,
    Refresh,
}

#[derive(Clone)]
pub enum Endpoint {
    Demo(Root),
    Desktop,
    Remote(u64),
    Disconnected,
}

#[derive(Clone)]
pub struct Request {
    pub sequence: u64,
    pub endpoint: Endpoint,
    pub path: PathBuf,
    pub hidden: bool,
    pub(crate) movement: Move,
    editor: String,
}

impl Request {
    pub fn reveal_file(&mut self) -> bool {
        let Some(name) = self.path.file_name() else {
            return false;
        };
        self.hidden |= name.as_encoded_bytes().starts_with(b".");
        self.movement = Move::Reveal(name.to_owned());
        self.path.pop()
    }

    pub fn local_list(&mut self, preview: impl FnOnce(&Self, Listing)) -> io::Result<Listing> {
        match self.read_directory(|list| preview(self, list)) {
            Err(e)
                if e.kind() == io::ErrorKind::NotADirectory
                    && matches!(self.movement, Move::Address)
                    && self.reveal_file() =>
            {
                // Only publish the complete parent listing. Panel::complete checks
                // the exact name and regular-file type before changing directories.
                self.read_directory(|_| {})
            }
            result => result,
        }
    }

    fn read_directory(&self, preview: impl FnOnce(Listing)) -> io::Result<Listing> {
        match &self.endpoint {
            Endpoint::Demo(root) => root.list(&self.path, self.hidden, preview),
            Endpoint::Desktop => local::desktop(&self.path, self.hidden, preview),
            Endpoint::Remote(_) | Endpoint::Disconnected => Err(io::Error::other(tr!(
                "远端路径不能用于本机目录请求",
                "Cannot use a remote path for a local directory request"
            ))),
        }
    }
}

pub struct Panel {
    pub endpoint: Endpoint,
    pub home: PathBuf,
    pub listing: Option<Listing>,
    pub selected: BTreeSet<usize>,
    pub cursor: Option<usize>,
    pub scroll: (usize, f32),
    pub restore_scroll: bool,
    pub completion: crate::completion::Completion,
    pub address: String,
    pub error: Option<String>,
    pub hidden: bool,
    pub loading: bool,
    pub favorites: Vec<PathBuf>,
    pub changed: bool,
    pub back: Vec<PathBuf>,
    pub forward: Vec<PathBuf>,
    sequence: u64,
}

pub fn address_for(path: &Path) -> String {
    match path.to_str() {
        Some(s) if !s.contains(char::is_control) => s.to_owned(),
        _ => display(path.as_os_str()),
    }
}

impl Panel {
    pub fn space(&self) -> crate::paths::Space {
        crate::paths::Space::for_remote(matches!(
            self.endpoint,
            Endpoint::Remote(_) | Endpoint::Disconnected
        ))
    }

    pub fn new(root: Root) -> Self {
        Self::at(Endpoint::Demo(root), "/".into())
    }

    pub fn at(endpoint: Endpoint, home: PathBuf) -> Self {
        Self {
            endpoint,
            address: address_for(&home),
            home,
            listing: None,
            selected: BTreeSet::new(),
            cursor: None,
            scroll: (0, 0.),
            restore_scroll: false,
            completion: Default::default(),
            error: None,
            hidden: false,
            loading: false,
            favorites: vec![],
            changed: false,
            back: vec![],
            forward: vec![],
            sequence: 0,
        }
    }

    pub fn start_path(
        &mut self,
        nav: Option<&crate::state::Navigation>,
        configured: &str,
    ) -> PathBuf {
        let previous = nav
            .map(|v| v.restore(self))
            .unwrap_or_else(|| self.home.clone());
        let Some(path) = crate::profiles::initial_path(self.space(), &self.home, configured) else {
            return previous;
        };
        if path != previous {
            self.scroll = (0, 0.);
            self.restore_scroll = true;
        }
        path
    }

    pub fn path(&self) -> &Path {
        self.listing.as_ref().map_or(&self.home, |l| &l.path)
    }

    pub fn dirty(&self) -> bool {
        self.address != address_for(self.path())
    }
    pub fn revert(&mut self) {
        self.completion.invalidate();
        self.address = address_for(self.path());
        self.error = None;
    }

    pub fn submit(&mut self) -> Option<Request> {
        // Do not interpret escaped editor placeholders as filesystem names.
        let edited = self.dirty();
        let path = if edited {
            match self.space().expand(self.path(), &self.home, &self.address) {
                Ok(path) => path,
                Err(e) => {
                    self.error = Some(e.to_string());
                    return None;
                }
            }
        } else {
            self.path().to_owned()
        };
        let directory_only = self.address.ends_with('/')
            || (cfg!(windows)
                && self.space() == crate::paths::Space::Local
                && self.address.ends_with('\\'));
        let movement = if edited && !directory_only {
            Move::Address
        } else {
            Move::Visit
        };
        Some(self.begin(path, movement, self.hidden))
    }

    pub fn begin(&mut self, path: PathBuf, movement: Move, hidden: bool) -> Request {
        self.completion.invalidate();
        self.sequence += 1;
        self.loading = true;
        self.error = None;
        Request {
            sequence: self.sequence,
            endpoint: self.endpoint.clone(),
            path,
            hidden,
            movement,
            editor: self.address.clone(),
        }
    }

    pub fn complete(&mut self, req: Request, result: io::Result<Listing>) {
        if req.sequence != self.sequence
            || !match (&self.endpoint, &req.endpoint) {
                (Endpoint::Remote(a), Endpoint::Remote(b)) => a == b,
                (Endpoint::Demo(_), Endpoint::Demo(_)) | (Endpoint::Desktop, Endpoint::Desktop) => {
                    true
                }
                _ => false,
            }
        {
            return;
        }
        // A partial refresh must not discard a selection outside the first page.
        if result.as_ref().is_ok_and(|l| l.partial)
            && self.listing.is_some()
            && self.path() == req.path
        {
            return;
        }
        self.loading = false;
        let listing = match result {
            Ok(listing) => listing,
            Err(e) => {
                let hint = match (&self.endpoint, e.kind()) {
                    (
                        Endpoint::Desktop,
                        io::ErrorKind::NotFound
                        | io::ErrorKind::PermissionDenied
                        | io::ErrorKind::NotADirectory,
                    ) => tr!(
                        " · 请检查挂载和访问权限，重新选择目录或返回起始目录",
                        " · Check the mount and permissions, then choose another directory or go home"
                    ),
                    _ => "",
                };
                self.error = Some(format!("{} · {e}{hint}", display(req.path.as_os_str())));
                return;
            }
        };
        let old = self.path().to_owned();
        if listing.path != req.path {
            self.error = Some(
                tr!(
                    "目录响应路径不匹配",
                    "Unexpected directory in server response"
                )
                .into(),
            );
            return;
        }
        // Validate against the final sorted listing before changing history or selection.
        let reveal = if let Move::Reveal(name) = &req.movement {
            let Some(index) = listing
                .find_name(name, Kind::File)
                .filter(|&i| listing.entries[i].kind == Kind::File)
            else {
                self.error = Some(trf!(
                    "文件已变化或不存在 · {}",
                    "File changed or missing · {}",
                    display(name)
                ));
                return;
            };
            Some(index)
        } else {
            None
        };
        let edited_since_submit = self.address != req.editor;
        if self.listing.is_some() && old != req.path {
            match req.movement {
                Move::Back => {
                    self.back.pop();
                    self.forward.push(old);
                }
                Move::Forward => {
                    self.forward.pop();
                    self.back.push(old);
                }
                Move::Visit | Move::Address | Move::Reveal(_) => {
                    self.back.push(old);
                    self.forward.clear();
                }
                Move::Refresh => {}
            }
            self.selected.clear();
            self.cursor = None;
            self.scroll = (0, 0.);
            self.restore_scroll = true;
        } else if let Some(previous) = &self.listing {
            // Sparse selections need only binary lookups, not a walk over the whole directory.
            let remap = |i: usize| previous.entries.get(i).and_then(|e| listing.find(e));
            if self.selected.len() <= listing.entries.len() / 16 {
                self.selected = self.selected.iter().filter_map(|&i| remap(i)).collect();
            } else {
                let names: HashSet<_> = self
                    .selected
                    .iter()
                    .map(|&i| &previous.entries[i].name)
                    .collect();
                self.selected = listing
                    .entries
                    .iter()
                    .enumerate()
                    .filter_map(|(i, e)| names.contains(&e.name).then_some(i))
                    .collect();
            }
            self.cursor = self.cursor.and_then(remap);
            self.scroll.0 = remap(self.scroll.0)
                .unwrap_or_else(|| self.scroll.0.min(listing.entries.len().saturating_sub(1)));
            self.restore_scroll = true;
        }
        if let Some(index) = reveal {
            self.selected = [index].into();
            self.cursor = Some(index);
            self.scroll = (index.saturating_sub(2), 0.);
            self.restore_scroll = true;
        }
        self.hidden = req.hidden;
        self.changed |= !listing.partial;
        self.loading = listing.partial;
        self.listing = Some(listing);
        if !edited_since_submit {
            self.revert();
        }
    }

    pub fn ready(&self) -> bool {
        !matches!(self.endpoint, Endpoint::Disconnected)
            && self.listing.as_ref().is_some_and(|l| !l.partial)
            && !self.loading
            && !self.dirty()
            && self.error.is_none()
    }

    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    pub fn check_paths(&self, other: &Self) -> Result<(), &'static str> {
        if self.loading || other.loading {
            return Err(tr!("正在读取目录", "Loading directory"));
        }
        if self.dirty() || other.dirty() {
            return Err(tr!(
                "请按 Enter 跳转或 Esc 恢复路径",
                "Press Enter to go or Esc to restore the path"
            ));
        }
        if !self.ready() || !other.ready() {
            return Err(tr!(
                "请刷新目录或按 Esc 返回已加载路径",
                "Refresh or press Esc to restore the loaded path"
            ));
        }
        Ok(())
    }

    pub fn check(&self, other: &Self) -> Result<(), &'static str> {
        self.check_paths(other)?;
        if self.selected.is_empty() {
            return Err(tr!(
                "请先选择源文件或目录",
                "Select a source file or directory"
            ));
        }
        Ok(())
    }

    pub fn hint(&self, other: &Self) -> Result<String, &'static str> {
        self.check(other)?;
        let i = *self.selected.first().unwrap();
        let entry = &self.listing.as_ref().unwrap().entries[i];
        let path = other.space().join(other.path(), &entry.name);
        let example = if self.selected.len() > 1 {
            tr!("首项 ", "First: ")
        } else {
            ""
        };
        Ok(trf!(
            "{} 项 · {example}{}{}",
            "{} selected · {example}{}{}",
            self.selected.len(),
            display(path.as_os_str()),
            if entry.kind == Kind::Directory {
                "/"
            } else {
                ""
            }
        ))
    }

    #[cfg(all(test, unix))]
    pub fn batch(&self, other: &Self) -> Result<Batch, &'static str> {
        self.batch_into(other, &Selection::selected(0, self))
    }

    pub fn batch_into(&self, other: &Self, selection: &Selection) -> Result<Batch, &'static str> {
        selection.validate(self, other)?;
        let listing = other.listing.as_ref().unwrap();
        let mut dst = listing
            .location
            .clone()
            .ok_or(tr!("当前仅支持浏览", "Browsing only"))?;
        if let Some(i) = selection.child {
            dst = dst.child(&listing.entries[i])?;
        }
        let source = self.listing.as_ref().unwrap();
        Ok(Batch {
            source: source
                .location
                .clone()
                .ok_or(tr!("当前仅支持浏览", "Browsing only"))?,
            destination: dst,
            entries: selection
                .rows
                .iter()
                .map(|&i| source.entries[i].clone())
                .collect(),
        })
    }
}

/// Indices refer to the immutable listing version captured at drag start.
pub struct Selection {
    pub source: usize,
    pub rows: Vec<usize>,
    pub child: Option<usize>,
}
impl Selection {
    pub fn selected(source: usize, p: &Panel) -> Self {
        Self {
            source,
            rows: p.selected.iter().copied().collect(),
            child: None,
        }
    }
    pub fn validate(&self, src: &Panel, dst: &Panel) -> Result<(), &'static str> {
        src.check_paths(dst)?;
        if self.rows.is_empty()
            || self
                .rows
                .iter()
                .any(|&i| i >= src.listing.as_ref().unwrap().entries.len())
        {
            return Err(tr!("请选择有效的源项目", "Select a valid source"));
        }
        if let Some(i) = self.child
            && !dst
                .listing
                .as_ref()
                .unwrap()
                .entries
                .get(i)
                .is_some_and(|e| e.kind == Kind::Directory)
        {
            return Err(tr!("只能投放到真实目录", "Drop onto a directory"));
        }
        Ok(())
    }
    pub fn parent(dst: &Panel, child: Option<usize>) -> PathBuf {
        match child {
            None => dst.path().to_owned(),
            Some(i) => dst
                .space()
                .join(dst.path(), &dst.listing.as_ref().unwrap().entries[i].name),
        }
    }
}
