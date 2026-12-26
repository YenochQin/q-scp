use crate::directory::{Kind, Listing, display, resolve};
use crate::local::{self, Batch, Root};
use std::{
    collections::{BTreeSet, HashSet},
    io,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug)]
pub enum Move {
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
    movement: Move,
    editor: String,
}

impl Request {
    pub fn local_list(&self) -> io::Result<Listing> {
        match &self.endpoint {
            Endpoint::Demo(root) => root.list(&self.path, self.hidden),
            Endpoint::Desktop => local::desktop(&self.path, self.hidden),
            Endpoint::Remote(_) | Endpoint::Disconnected => {
                Err(io::Error::other("远端路径不能用于本机目录请求"))
            }
        }
    }
}

pub struct Panel {
    pub endpoint: Endpoint,
    pub home: PathBuf,
    pub listing: Option<Listing>,
    pub selected: BTreeSet<usize>,
    pub cursor: Option<usize>,
    pub address: String,
    pub error: Option<String>,
    pub hidden: bool,
    pub loading: bool,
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
            error: None,
            hidden: false,
            loading: false,
            back: vec![],
            forward: vec![],
            sequence: 0,
        }
    }

    pub fn path(&self) -> &Path {
        self.listing.as_ref().map_or(&self.home, |l| &l.path)
    }

    pub fn dirty(&self) -> bool {
        self.address != address_for(self.path())
    }
    pub fn revert(&mut self) {
        self.address = address_for(self.path());
        self.error = None;
    }

    pub fn submit(&mut self) -> Option<Request> {
        // Do not interpret escaped editor placeholders as filesystem names.
        let path = if self.dirty() {
            let (base, input) = match self.address.as_str() {
                "~" | "~/" => (self.home.as_path(), "."),
                s if s.starts_with("~/") => (self.home.as_path(), s[2..].trim_start_matches('/')),
                s => (self.path(), s),
            };
            match resolve(base, input) {
                Ok(path) => path,
                Err(e) => {
                    self.error = Some(e.to_string());
                    return None;
                }
            }
        } else {
            self.path().to_owned()
        };
        Some(self.begin(path, Move::Visit, self.hidden))
    }

    pub fn begin(&mut self, path: PathBuf, movement: Move, hidden: bool) -> Request {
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
                self.error = Some(format!("{} · {e}", display(req.path.as_os_str())));
                return;
            }
        };
        let old = self.path().to_owned();
        if listing.path != req.path {
            self.error = Some("目录响应路径不匹配".into());
            return;
        }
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
                Move::Visit => {
                    self.back.push(old);
                    self.forward.clear();
                }
                Move::Refresh => {}
            }
            self.selected.clear();
            self.cursor = None;
        } else if let Some(previous) = &self.listing {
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
            self.cursor = self.cursor.and_then(|i| {
                listing
                    .entries
                    .iter()
                    .position(|e| e.name == previous.entries[i].name)
            });
        }
        self.hidden = req.hidden;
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

    pub fn check(&self, other: &Self) -> Result<(), &'static str> {
        if self.loading || other.loading {
            return Err("正在读取目录");
        }
        if self.dirty() || other.dirty() {
            return Err("请按 Enter 跳转或 Esc 恢复路径");
        }
        if !self.ready() || !other.ready() {
            return Err("请刷新目录或按 Esc 返回已加载路径");
        }
        if self.selected.is_empty() {
            return Err("请先选择源文件或目录");
        }
        Ok(())
    }

    pub fn hint(&self, other: &Self) -> Result<String, &'static str> {
        self.check(other)?;
        let i = *self.selected.first().unwrap();
        let entry = &self.listing.as_ref().unwrap().entries[i];
        let path = other.path().join(&entry.name);
        let example = if self.selected.len() > 1 {
            "首项 "
        } else {
            ""
        };
        Ok(format!(
            "{} 项 · {example}{}{}",
            self.selected.len(),
            display(path.as_os_str()),
            if entry.kind == Kind::Directory {
                "/"
            } else {
                ""
            }
        ))
    }

    pub fn batch(&self, other: &Self) -> Result<Batch, &'static str> {
        self.check(other)?;
        let source = self.listing.as_ref().unwrap();
        Ok(Batch {
            source: source.location.clone().ok_or("当前仅支持浏览")?,
            destination: other
                .listing
                .as_ref()
                .unwrap()
                .location
                .clone()
                .ok_or("当前仅支持浏览")?,
            entries: self
                .selected
                .iter()
                .map(|&i| source.entries[i].clone())
                .collect(),
        })
    }
}
