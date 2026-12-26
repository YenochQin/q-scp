//! Path candidates never navigate. A query belongs to one edit on one panel.
use crate::directory::{Kind, Listing, resolve};
use std::{
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(Clone, Debug)]
pub struct Query {
    id: u64,
    pub parent: PathBuf,
}

#[derive(Default)]
pub struct Completion {
    pub focused: bool,
    pub tab: bool,
    pub candidates: Vec<String>,
    text: String,
    prefix: String,
    id: u64,
    pending: Option<(Instant, Query)>,
    cache: Option<(PathBuf, Vec<OsString>)>,
}

pub fn expand(base: &Path, home: &Path, input: &str) -> std::io::Result<PathBuf> {
    let (parent, path) = match input {
        "~" | "~/" => (home, "."),
        s if s.starts_with("~/") => (home, s[2..].trim_start_matches('/')),
        _ => (base, input),
    };
    resolve(parent, path)
}

fn matches<T>(rows: &[T], name: impl Fn(&T) -> &OsStr, prefix: &str) -> Vec<String> {
    let start = rows.partition_point(|e| name(e) < OsStr::new(prefix));
    rows[start..]
        .iter()
        .map(name)
        .take_while(|n| n.as_encoded_bytes().starts_with(prefix.as_bytes()))
        .filter_map(|n| n.to_str())
        .filter(|n| !n.contains(char::is_control))
        .take(6)
        .map(String::from)
        .collect()
}

impl Completion {
    pub fn invalidate(&mut self) {
        self.id += 1;
        self.pending = None;
        self.cache = None;
        self.candidates.clear();
        self.text.clear();
        self.tab = false;
    }

    pub fn edit(
        &mut self,
        input: &str,
        home: &Path,
        listing: &Listing,
        hidden: bool,
        remote: bool,
    ) {
        if self.text == input {
            return;
        }
        self.id += 1;
        self.pending = None;
        self.tab = false;
        self.text = input.into();
        self.candidates.clear();
        if input.is_empty() {
            return;
        }
        let (dir, tail) = input.rsplit_once('/').map_or((".", input), |(dir, last)| {
            (if dir.is_empty() { "/" } else { dir }, last)
        });
        let Ok(parent) = expand(&listing.path, home, dir) else {
            return;
        };
        self.prefix = tail.into();
        if parent == listing.path && !listing.partial && (hidden || !tail.starts_with('.')) {
            let end = listing
                .entries
                .partition_point(|e| e.kind == Kind::Directory);
            self.candidates = matches(&listing.entries[..end], |e| &e.name, tail);
        } else if let Some((path, names)) = &self.cache
            && path == &parent
        {
            self.candidates = matches(names, |n| n, tail);
        } else {
            let delay = Duration::from_millis(if remote { 200 } else { 50 });
            self.pending = Some((
                Instant::now() + delay,
                Query {
                    id: self.id,
                    parent,
                },
            ));
        }
    }

    pub fn due(&mut self, ui: &mut cpui::Ui<'_>) -> Option<Query> {
        let (when, _) = self.pending.as_ref()?;
        let delay = when.saturating_duration_since(Instant::now());
        if !delay.is_zero() {
            ui.request_repaint_after(delay);
            return None;
        }
        self.pending.take().map(|(_, q)| q)
    }
    pub fn receive(&mut self, query: Query, names: Vec<OsString>) {
        if query.id != self.id {
            return;
        }
        self.candidates = matches(&names, |n| n, &self.prefix);
        if self.candidates.is_empty() {
            self.tab = false;
        }
        self.cache = Some((query.parent, names));
    }

    pub fn accept(&mut self, input: &mut String, i: usize) {
        if self.text != *input {
            return;
        }
        if let Some(name) = self.candidates.get(i) {
            input.truncate(input.len() - self.prefix.len());
            input.push_str(name);
            input.push('/');
            self.candidates.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stale_queries_and_invalidated_edits_are_ignored() {
        let listing = Listing::new("/start".into(), vec![], None);
        let mut c = Completion::default();
        c.edit("/a/d", Path::new("/"), &listing, false, true);
        let (due, old) = c.pending.clone().unwrap();
        assert!(due.saturating_duration_since(Instant::now()) > Duration::from_millis(100));
        c.edit("/b/d", Path::new("/"), &listing, false, true);
        let (_, latest) = c.pending.clone().unwrap();
        c.receive(latest.clone(), vec!["directory".into()]);
        c.receive(old, vec!["discard".into()]);
        assert_eq!(c.candidates, ["directory"]);
        c.edit("/b/dir", Path::new("/"), &listing, false, true);
        assert!(c.pending.is_none());
        assert_eq!(c.candidates, ["directory"]);
        c.invalidate();
        c.receive(latest, vec!["deleted".into()]);
        assert!(c.candidates.is_empty());
    }
}
