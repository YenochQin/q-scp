//! Private state, serialized by one writer. Only workers wait for durable checkpoints.
use crate::{
    panel::Panel,
    remote::{Identity, Target},
    transfer::Plan,
};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    fs::{self, File},
    io::{self, Error, ErrorKind},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Component, Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};

pub mod path {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::{
        ffi::OsString,
        path::{Path, PathBuf},
    };
    pub fn serialize<S: Serializer>(value: &Path, s: S) -> Result<S::Ok, S::Error> {
        value.as_os_str().serialize(s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<PathBuf, D::Error> {
        OsString::deserialize(d).map(PathBuf::from)
    }
}

fn valid(p: &Path) -> bool {
    p.is_absolute()
        && !p.as_os_str().as_encoded_bytes().contains(&0)
        && !p.components().any(|c| matches!(c, Component::ParentDir))
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Navigation {
    pub path: OsString,
    pub back: Vec<OsString>,
    pub forward: Vec<OsString>,
    pub favorites: Vec<OsString>,
    pub hidden: bool,
    pub scroll: (usize, f32),
}
impl Navigation {
    pub fn capture(p: &Panel) -> Option<Self> {
        let listing = p.listing.as_ref().filter(|l| !l.partial)?;
        let paths = |v: &[PathBuf]| {
            v[v.len().saturating_sub(128)..]
                .iter()
                .map(|p| p.as_os_str().to_owned())
                .collect()
        };
        Some(Self {
            path: listing.path.clone().into_os_string(),
            back: paths(&p.back),
            forward: paths(&p.forward),
            favorites: p
                .favorites
                .iter()
                .map(|p| p.as_os_str().to_owned())
                .collect(),
            hidden: p.hidden,
            scroll: p.scroll,
        })
    }
    pub fn restore(&self, p: &mut Panel) -> PathBuf {
        let paths = |items: &[OsString]| {
            items
                .iter()
                .map(PathBuf::from)
                .filter(|v| valid(v))
                .collect()
        };
        p.back = paths(&self.back);
        p.forward = paths(&self.forward);
        p.favorites = paths(&self.favorites);
        p.hidden = self.hidden;
        p.scroll = self.scroll;
        p.restore_scroll = true;
        let path = PathBuf::from(&self.path);
        if valid(&path) { path } else { p.home.clone() }
    }
}

#[derive(Default, Serialize, Deserialize)]
pub struct Settings {
    pub local: Option<Navigation>,
    pub hosts: Vec<(Identity, Navigation)>,
    pub last: Option<Target>,
    pub split: f32,
}

fn read_review_flag<'de, D: serde::Deserializer<'de>>(de: D) -> Result<bool, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Flag {
        Current(bool),
        Legacy(String),
    }
    Ok(match Flag::deserialize(de)? {
        Flag::Current(value) => value,
        Flag::Legacy(name) => name != "Sftp",
    })
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Checkpoint {
    // Older directory-staging checkpoints must be inspected before a new copy.
    #[serde(
        default,
        alias = "backend",
        deserialize_with = "read_review_flag",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub review_required: bool,
    #[serde(with = "path")]
    pub source: PathBuf,
    #[serde(with = "path")]
    pub destination: PathBuf,
    #[serde(with = "path")]
    pub temporary: PathBuf,
    pub confirmed: u64,
    pub source_entry: crate::directory::Entry,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Record {
    pub plan: Plan,
    pub current: Option<Checkpoint>,
    pub completed: usize,
}

impl Record {
    pub fn matches(&self, host: &Identity, home: &Path) -> bool {
        self.valid()
            && self.plan.host.address == host.address
            && self.plan.host.target.host == host.target.host
            && self.plan.host.target.port == host.target.port
            && self.plan.home == home
    }

    fn valid(&self) -> bool {
        let p = &self.plan;
        p.host.target.validate().is_ok()
            && valid(&p.home)
            && valid(&p.src)
            && valid(&p.dst)
            && p.src.file_name() == Some(p.entry.name.as_os_str())
            && p.dst.file_name().is_some()
            && self.current.as_ref().is_none_or(|c| {
                valid(&c.source)
                    && valid(&c.destination)
                    && valid(&c.temporary)
                    && c.source.starts_with(&p.src)
                    && c.destination.starts_with(&p.dst)
                    && c.temporary.parent() == c.destination.parent()
            })
    }
}

enum Write {
    Settings(Settings),
    Task(String, Box<Record>, Option<mpsc::Sender<io::Result<()>>>),
    Forget(String),
    Stop,
}

#[derive(Clone)]
pub struct Writer(mpsc::Sender<Write>);

#[derive(Clone)]
pub struct Ticket {
    pub id: String,
    writer: Writer,
}

impl Writer {
    pub fn register(&self, plan: &Plan) -> io::Result<Ticket> {
        self.register_record(Record {
            plan: plan.clone(),
            completed: 0,
            current: None,
        })
    }
    pub fn register_record(&self, record: Record) -> io::Result<Ticket> {
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce).map_err(|_| Error::other("无法分配任务编号"))?;
        let id = format!("task-{:032x}.json", u128::from_ne_bytes(nonce));
        let ticket = Ticket {
            id,
            writer: self.clone(),
        };
        ticket.send(record, None)?;
        Ok(ticket)
    }
    pub fn forget(&self, id: String) {
        let _ = self.0.send(Write::Forget(id));
    }
}

impl Ticket {
    fn send(&self, record: Record, ack: Option<mpsc::Sender<io::Result<()>>>) -> io::Result<()> {
        self.writer
            .0
            .send(Write::Task(self.id.clone(), Box::new(record), ack))
            .map_err(|_| Error::other("状态写入线程已停止"))
    }
    pub fn checkpoint(&self, record: Record) -> io::Result<()> {
        let (tx, rx) = mpsc::channel();
        self.send(record, Some(tx))?;
        rx.recv().map_err(|_| Error::other("状态写入线程已停止"))?
    }
    pub fn forget(self) {
        self.writer.forget(self.id);
    }
}

pub struct Store {
    pub writer: Writer,
    failed: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
    _lock: File,
}
pub struct Loaded {
    pub store: Store,
    pub settings: Settings,
    pub interrupted: Vec<(String, Record)>,
}
impl Store {
    pub fn open() -> io::Result<Loaded> {
        let state = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|v| v.is_absolute())
            .or_else(|| std::env::home_dir().map(|h| h.join(".local/state")))
            .ok_or_else(|| Error::other("没有可用的用户状态目录"))?;
        Self::at(state.join("q-scp"))
    }
    pub fn at(dir: PathBuf) -> io::Result<Loaded> {
        private_dir(&dir)?;
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
            .open(dir.join(".lock"))?;
        lock.try_lock()
            .map_err(|_| Error::other("状态目录已被其他实例占用"))?;
        let mut interrupted = Vec::new();
        let mut settings = Settings::default();
        let mut damaged = false;
        for item in fs::read_dir(&dir)? {
            let item = item?;
            if !item.file_type()?.is_file() {
                continue;
            }
            let Some(id) = item.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if id == "navigation.json" {
                match read(&item.path()) {
                    Ok(value) => settings = value,
                    Err(_) => damaged = true,
                }
            } else if id
                .strip_prefix("task-")
                .and_then(|s| s.strip_suffix(".json"))
                .is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            {
                match read::<Record>(&item.path()) {
                    Ok(value) if value.valid() => interrupted.push((id, value)),
                    _ => damaged = true,
                }
            }
        }
        let (tx, rx) = mpsc::channel();
        let failed = Arc::new(AtomicBool::new(damaged));
        let warning = failed.clone();
        let thread = thread::Builder::new()
            .name("q-scp-state".into())
            .spawn(move || {
                while let Ok(write) = rx.recv() {
                    let result = match write {
                        Write::Settings(v) => save(&dir, "navigation.json", &v),
                        Write::Task(id, v, ack) => {
                            let result = save(&dir, &id, &v);
                            if let Some(ack) = ack {
                                let response = result
                                    .as_ref()
                                    .map(|_| ())
                                    .map_err(|_| Error::other("无法写入恢复记录，停止传输"));
                                let _ = ack.send(response);
                            }
                            result
                        }
                        Write::Forget(id) => match fs::remove_file(dir.join(id)) {
                            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
                            other => other,
                        },
                        Write::Stop => break,
                    };
                    if result.is_err() {
                        warning.store(true, Ordering::Relaxed);
                    }
                }
            })?;
        let store = Self {
            writer: Writer(tx),
            failed,
            thread: Some(thread),
            _lock: lock,
        };
        Ok(Loaded {
            store,
            settings,
            interrupted,
        })
    }
    pub fn save(&self, settings: Settings) {
        let _ = self.writer.0.send(Write::Settings(settings));
    }
    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }
}

pub(crate) fn private_dir(dir: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(dir)?;
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir()
        || meta.uid() != fs::metadata("/proc/self")?.uid()
        || meta.permissions().mode() & 0o077 != 0
    {
        return Err(Error::other("目录需为当前用户私有目录（0700）"));
    }
    Ok(())
}
pub(crate) fn read<T: serde::de::DeserializeOwned>(path: &Path) -> io::Result<T> {
    let file = File::options()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(path)?;
    if file.metadata()?.len() > 16 * 1024 * 1024 {
        return Err(Error::other("记录过大"));
    }
    Ok(serde_json::from_reader(std::io::BufReader::new(file))?)
}
pub(crate) fn save(dir: &Path, name: &str, data: &impl Serialize) -> io::Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    std::io::Write::write_all(&mut file, &serde_json::to_vec(data)?)?;
    file.as_file().sync_all()?;
    file.persist(dir.join(name)).map_err(|e| e.error)?;
    File::open(dir)?.sync_all()
}

impl Drop for Store {
    fn drop(&mut self) {
        let _ = self.writer.0.send(Write::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panel::Endpoint;
    use std::os::unix::{ffi::OsStringExt, fs::symlink};
    #[test]
    fn private_state_roundtrip_isolated_aliases_raw_paths_and_lock() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("state");
        let loaded = Store::at(dir.clone()).unwrap();
        assert!(Store::at(dir.clone()).is_err());
        let mut p = Panel::at(Endpoint::Desktop, "/local".into());
        let raw = PathBuf::from(OsString::from_vec(b"/local/dir-\xff".to_vec()));
        p.favorites.push(raw.clone());
        p.listing = Some(crate::directory::Listing::new(raw.clone(), vec![], None));
        let first = Navigation::capture(&p).unwrap();
        p.favorites.clear();
        let second = Navigation::capture(&p).unwrap();
        let identity = |host: &str| Identity {
            target: Target {
                host: host.into(),
                ..Default::default()
            },
            address: "user@fixture:22".into(),
        };
        loaded.store.save(Settings {
            local: Some(first.clone()),
            hosts: vec![(identity("a"), first), (identity("b"), second)],
            ..Default::default()
        });
        drop(loaded);
        let loaded = Store::at(dir.clone()).unwrap();
        assert_eq!(loaded.settings.hosts.len(), 2);
        assert_ne!(
            loaded.settings.hosts[0].0.target.host,
            loaded.settings.hosts[1].0.target.host
        );
        assert_eq!(loaded.settings.hosts[0].1.restore(&mut p), raw);
        assert_eq!(p.favorites[0], raw);
        loaded.settings.hosts[1].1.restore(&mut p);
        assert!(p.favorites.is_empty());
        drop(loaded);
        symlink(&dir, temp.path().join("link")).unwrap();
        assert!(Store::at(temp.path().join("link")).is_err());
    }
}
