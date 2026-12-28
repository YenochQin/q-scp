//! Queue state is owned by CPUI. Workers receive immutable endpoint and path snapshots.
mod engine;
mod io;
use crate::{
    directory::{Entry, Identity as LocalId},
    panel::{Endpoint, Panel, Selection},
    remote::Identity,
    state::{Record, Ticket, Writer},
};
use cpui::Waker;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::SystemTime,
};
use tokio::{runtime::Handle, task::JoinHandle};

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Plan {
    pub host: Identity,
    #[serde(with = "crate::state::path")]
    pub home: PathBuf,
    pub local_id: LocalId,
    pub upload: bool,
    #[serde(with = "crate::state::path")]
    pub src: PathBuf,
    #[serde(with = "crate::state::path")]
    pub dst: PathBuf,
    pub entry: Entry,
}

impl Plan {
    pub(crate) fn check_local_parent(&self) -> std::io::Result<()> {
        let local = if self.upload { &self.src } else { &self.dst };
        let path = local.parent().ok_or_else(|| {
            std::io::Error::other(tr!("本机路径无父目录", "Local path has no parent"))
        })?;
        let dir = crate::platform::pin(path).map_err(|e| {
            std::io::Error::new(
                e.kind(),
                trf!(
                    "本机目录不可用，请检查挂载和访问权限 · {e}",
                    "Local directory unavailable. Check mounts and permissions · {e}"
                ),
            )
        })?;
        if dir.identity()? != self.local_id {
            return Err(std::io::Error::other(tr!(
                "本机目录已更换，请重新选择",
                "Local directory replaced. Select it again."
            )));
        }
        Ok(())
    }

    pub fn source_space(&self) -> crate::paths::Space {
        crate::paths::Space::for_remote(!self.upload)
    }
    pub fn target_space(&self) -> crate::paths::Space {
        crate::paths::Space::for_remote(self.upload)
    }

    pub fn target_side(&self) -> usize {
        usize::from(self.upload)
    }
    fn overlaps(&self, other: &Self) -> bool {
        // Downloads from distinct hosts still share one local namespace.
        self.upload == other.upload
            && (!self.upload || self.host.address == other.host.address)
            && self.target_space().may_overlap(&self.dst, &other.dst)
    }
}

#[derive(Clone, Debug)]
struct Item {
    src: PathBuf,
    dst: PathBuf,
}
impl From<&Plan> for Item {
    fn from(plan: &Plan) -> Self {
        Self {
            src: plan.src.clone(),
            dst: plan.dst.clone(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Collision {
    File,
    Directory,
    Other,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Decision {
    Skip,
    KeepBoth,
    Replace,
    Merge,
}
impl Collision {
    fn accepts(self, d: Decision) -> bool {
        match d {
            Decision::Skip | Decision::KeepBoth => true,
            Decision::Replace => self == Self::File,
            Decision::Merge => self == Self::Directory,
        }
    }
}
#[derive(Clone)]
pub struct Conflict {
    pub kind: Collision,
    pub src: PathBuf,
    pub dst: PathBuf,
    pub from: Entry,
    pub to: Entry,
}
type Rules = Arc<Mutex<HashMap<Collision, Decision>>>;

#[derive(Clone, Default)]
pub struct Progress {
    // Resolve the label when drawn, even if the worker is waiting during a language change.
    pub stage: Option<fn() -> &'static str>,
    pub discovered: usize,
    pub completed: usize,
    pub bytes: u64,
    pub speed: f64,
    pub total: Option<u64>,
    pub conflict: Option<Arc<Conflict>>,
    pub destination: PathBuf,
}

#[derive(Default)]
struct Control {
    cancelled: AtomicBool,
    progress: Mutex<Progress>,
    answer: Mutex<Option<(Arc<Conflict>, Decision)>>,
}

/// Retry keeps warnings about completed work, independent of their language.
#[derive(Debug)]
pub enum Note {
    Attempt(String),
    Keep(String),
}

impl Note {
    pub fn text(&self) -> &str {
        match self {
            Self::Attempt(text) | Self::Keep(text) => text,
        }
    }
}

#[derive(Default)]
pub struct Report {
    pub completed: usize,
    pub bytes: u64,
    pub skipped: usize,
    pub notes: Vec<Note>,
    pub cancelled: bool,
    failures: Vec<Item>,
    review: Option<(Item, Option<PathBuf>)>,
    reviewed: bool,
    rescan: bool,
    pub destination: PathBuf,
}

impl Report {
    pub fn needs_review(&self) -> bool {
        self.review.is_some()
    }
    pub fn retryable(&self) -> bool {
        !self.needs_review() && (self.cancelled || self.rescan || !self.failures.is_empty())
    }
    pub fn failed_count(&self) -> usize {
        self.failures.len()
    }
    pub fn label(&self) -> &'static str {
        if self.needs_review() {
            tr!("待核对", "Needs review")
        } else if self.reviewed {
            tr!("核对后待决定", "Reviewed · awaiting decision")
        } else if self.cancelled {
            tr!("已取消", "Cancelled")
        } else if self.rescan || !self.failures.is_empty() {
            if self.completed > 0 {
                tr!("部分完成", "Partially complete")
            } else {
                tr!("失败", "Failed")
            }
        } else if self.skipped > 0 {
            tr!("有跳过", "Some skipped")
        } else if !self.notes.is_empty() {
            tr!("完成 · 有提示", "Completed with notes")
        } else {
            tr!("成功", "Complete")
        }
    }
}

struct Running {
    control: Arc<Control>,
    rx: mpsc::Receiver<Report>,
    task: JoinHandle<()>,
}

impl Drop for Running {
    fn drop(&mut self) {
        // A detached worker must never wait forever on a UI conflict.
        if !self.task.is_finished() {
            self.control.cancelled.store(true, Ordering::Relaxed);
        }
    }
}

pub struct Job {
    pub plan: Plan,
    pub batch: u64,
    pub attempts: usize,
    pub started: Option<SystemTime>,
    pub result: Option<Report>,
    pub expanded: bool,
    pub apply_all: bool,
    prior: Option<Report>,
    rules: Rules,
    control: Arc<Control>,
    worker: Option<Running>,
    ticket: Option<Ticket>,
}

impl Job {
    fn new(plan: Plan, batch: u64, rules: Rules) -> Self {
        Self {
            plan,
            batch,
            rules,
            attempts: 0,
            started: None,
            result: None,
            prior: None,
            expanded: false,
            apply_all: false,
            worker: None,
            ticket: None,
            control: Arc::default(),
        }
    }
    fn register(&mut self, writer: Option<&Writer>) {
        if self.ticket.is_none()
            && let Some(writer) = writer
        {
            match writer.register(&self.plan) {
                Ok(ticket) => self.ticket = Some(ticket),
                Err(e) => {
                    self.result = Some(Report {
                        notes: vec![Note::Attempt(e.to_string())],
                        failures: vec![Item::from(&self.plan)],
                        ..Default::default()
                    })
                }
            }
        }
    }
    fn finish_record(&mut self, report: &Report) {
        if !report.needs_review()
            && let Some(ticket) = self.ticket.take()
        {
            ticket.forget();
        }
    }
    pub fn active(&self) -> bool {
        self.result.is_none()
    }
    pub fn progress(&self) -> Progress {
        self.control.progress.lock().unwrap().clone()
    }
    pub fn cancelling(&self) -> bool {
        self.control.cancelled.load(Ordering::Relaxed)
    }
    pub fn cancel(&mut self) {
        if !self.active() {
            return;
        }
        self.control.cancelled.store(true, Ordering::Relaxed);
        if self.worker.is_none() {
            let mut report = self.prior.take().unwrap_or_default();
            report.cancelled = true;
            self.finish_record(&report);
            self.result = Some(report);
        }
    }
    #[cfg(all(test, target_os = "linux"))]
    pub fn answer(&mut self, d: Decision) {
        if let Some(c) = self.progress().conflict {
            self.respond(&c, d);
        }
    }
    pub fn respond(&mut self, shown: &Arc<Conflict>, d: Decision) {
        if let Some(c) = self.progress().conflict
            && Arc::ptr_eq(&c, shown)
            && c.kind.accepts(d)
        {
            if self.apply_all {
                self.rules.lock().unwrap().insert(c.kind, d);
            }
            *self.control.answer.lock().unwrap() = Some((c, d));
            self.apply_all = false;
        }
    }
    pub fn retry(&mut self) {
        if self
            .result
            .as_ref()
            .is_some_and(|r| r.retryable() || r.needs_review())
        {
            self.prior = self.result.take();
            self.started = None;
            self.control = Arc::default();
            // A retry never silently reuses an overwrite decision.
            self.rules = Arc::default();
            self.apply_all = false;
        }
    }
    fn launch(&mut self, runtime: &Handle, wake: Waker) {
        let (tx, rx) = mpsc::channel();
        let plan = self.plan.clone();
        let control = self.control.clone();
        let prior = self.prior.take();
        let rules = self.rules.clone();
        self.started = Some(SystemTime::now());
        self.attempts += 1;
        let ticket = self.ticket.clone();
        let task = runtime.spawn_blocking(move || {
            let report = engine::execute(plan, control, rules, prior, &wake, ticket);
            let _ = tx.send(report);
            wake.wake();
        });
        self.worker = Some(Running {
            rx,
            task,
            control: self.control.clone(),
        });
    }

    fn poll(&mut self) -> bool {
        let Some(w) = &self.worker else { return false };
        let result = match w.rx.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => Report {
                notes: vec![Note::Attempt(
                    tr!(
                        "工作线程异常结束，请人工检查目标",
                        "Worker stopped unexpectedly. Check the destination manually."
                    )
                    .into(),
                )],
                review: Some((Item::from(&self.plan), None)),
                ..Default::default()
            },
        };
        self.worker = None;
        self.expanded |= result.needs_review() || result.reviewed;
        self.finish_record(&result);
        self.result = Some(result);
        true
    }
}

#[derive(Default)]
pub struct Queue {
    pub jobs: Vec<Job>,
    pub writer: Option<Writer>,
    batch: u64,
    pub collapsed: bool,
}

impl Queue {
    pub fn enqueue(
        &mut self,
        panels: &[Panel; 2],
        selection: &Selection,
        host: &Identity,
    ) -> Result<(), &'static str> {
        let source = selection.source;
        let src = &panels[source];
        let dst = &panels[1 - source];
        selection.validate(src, dst)?;
        let parent = Selection::parent(dst, selection.child);
        if !matches!(panels[0].endpoint, Endpoint::Desktop)
            || !matches!(panels[1].endpoint, Endpoint::Remote(_))
        {
            return Err(tr!(
                "需要有效的 SFTP 连接",
                "An active SFTP connection is required"
            ));
        }
        crate::platform::require_transfer()?;
        let local = panels[0].listing.as_ref().unwrap();
        let local_id = match (source, selection.child) {
            (1, Some(i)) => local.entries[i].id.clone(),
            _ => local.local_id.clone(),
        }
        .ok_or(tr!("请刷新本机目录", "Refresh the local directory"))?;
        self.batch += 1;
        self.collapsed = false;
        let rules = Rules::default();
        for &i in &selection.rows {
            let entry = src.listing.as_ref().unwrap().entries[i].clone();
            let plan = Plan {
                host: host.clone(),
                home: panels[1].home.clone(),
                local_id: local_id.clone(),
                upload: source == 0,
                src: src.space().join(src.path(), &entry.name),
                dst: dst.space().join(&parent, &entry.name),
                entry,
            };
            let mut job = Job::new(plan, self.batch, rules.clone());
            job.register(self.writer.as_ref());
            self.jobs.push(job);
        }
        Ok(())
    }

    // Explicit restart only. Never inject a previous temporary path, confirmed
    // offset, SSH option, or overwrite rule into a new execution.
    pub fn recover(&mut self, record: &Record, host: &Identity, home: &std::path::Path) -> bool {
        if !record.matches(host, home) {
            return false;
        }
        let mut plan = record.plan.clone();
        plan.host = host.clone();
        self.batch += 1;
        let mut job = Job::new(plan, self.batch, Rules::default());
        if let Some(c) = &record.current
            && c.review_required
        {
            job.prior = Some(Report {
                destination: job.plan.dst.clone(),
                review: Some((
                    Item {
                        src: c.source.clone(),
                        dst: c.destination.clone(),
                    },
                    Some(c.temporary.clone()),
                )),
                rescan: true,
                ..Default::default()
            });
            if let Some(writer) = &self.writer {
                let Ok(ticket) = writer.register_record(record.clone()) else {
                    return false;
                };
                job.ticket = Some(ticket);
            }
        } else {
            job.register(self.writer.as_ref());
        }
        if job.result.is_some() {
            return false;
        }
        self.jobs.push(job);
        self.collapsed = false;
        true
    }

    pub fn busy(&self) -> bool {
        self.jobs.iter().any(Job::active)
    }
    pub fn cancel_all(&mut self) {
        for job in &mut self.jobs {
            job.cancel();
        }
    }
    pub fn shutdown(&mut self, runtime: &Handle) {
        self.cancel_all();
        for job in &mut self.jobs {
            if let Some(mut run) = job.worker.take() {
                let _ = runtime.block_on(&mut run.task);
            }
        }
    }

    // At most four active workers, two for one resolved server. Overlapping paths
    // are ordered even when the older worker is blocked on a conflict or retry.
    pub fn pump(&mut self, runtime: &Handle, wake: Waker) -> Vec<usize> {
        let mut finished = Vec::new();
        let mut running = Vec::new();
        for (i, j) in self.jobs.iter_mut().enumerate() {
            if j.poll() {
                finished.push(i);
            }
            if j.worker.is_some() {
                running.push(i);
            }
        }
        for i in 0..self.jobs.len() {
            if running.len() >= 4 {
                break;
            }
            let j = &self.jobs[i];
            if !j.active() || j.worker.is_some() {
                continue;
            }
            if running
                .iter()
                .filter(|&&k| self.jobs[k].plan.host.address == j.plan.host.address)
                .count()
                >= 2
            {
                continue;
            }
            if self.jobs.iter().enumerate().any(|(k, other)| {
                k != i
                    && other.active()
                    && (k < i || other.worker.is_some())
                    && j.plan.overlaps(&other.plan)
            }) {
                continue;
            }
            self.jobs[i].register(self.writer.as_ref());
            if !self.jobs[i].active() {
                continue;
            }
            self.jobs[i].launch(runtime, wake.clone());
            running.push(i);
        }
        finished
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
