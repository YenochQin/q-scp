use crate::local::{Batch, Kind, Listing, Root, display, resolve};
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

pub struct Request {
    pub sequence: u64,
    pub root: Root,
    pub path: PathBuf,
    pub hidden: bool,
    movement: Move,
}

pub struct Panel {
    root: Root,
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

impl Panel {
    pub fn new(root: Root) -> Self {
        Self {
            root,
            listing: None,
            selected: BTreeSet::new(),
            cursor: None,
            address: "/".into(),
            error: None,
            hidden: false,
            loading: false,
            back: vec![],
            forward: vec![],
            sequence: 0,
        }
    }

    pub fn path(&self) -> &Path {
        self.listing
            .as_ref()
            .map_or(Path::new("/"), |l| &l.location.path)
    }

    fn original_address(&self) -> String {
        let path = self.path();
        match path.to_str() {
            Some(s) if !s.contains(char::is_control) => s.to_owned(),
            _ => display(path.as_os_str()),
        }
    }

    pub fn dirty(&self) -> bool {
        self.address != self.original_address()
    }
    pub fn revert(&mut self) {
        self.address = self.original_address();
        self.error = None;
    }

    pub fn submit(&mut self) -> Option<Request> {
        // Do not interpret escaped editor placeholders as filesystem names.
        let path = if self.dirty() {
            match resolve(self.path(), &self.address) {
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
            root: self.root.clone(),
            path,
            hidden,
            movement,
        }
    }

    pub fn complete(&mut self, req: Request, result: io::Result<Listing>) {
        if req.sequence != self.sequence {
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
        self.listing = Some(listing);
        self.revert();
    }

    pub fn ready(&self) -> bool {
        self.listing.is_some() && !self.loading && !self.dirty() && self.error.is_none()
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
            source: source.location.clone(),
            destination: other.listing.as_ref().unwrap().location.clone(),
            entries: self
                .selected
                .iter()
                .map(|&i| source.entries[i].clone())
                .collect(),
        })
    }
}
