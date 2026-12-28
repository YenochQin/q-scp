use super::{
    Collision, Conflict, Control, Decision, Item, Note, Plan, Progress, Report, Rules,
    io::{self, Children, Folder, Side, Stream, uncertain},
};
use crate::{
    directory::{Entry, Kind, display},
    remote::Transport,
    state::{Checkpoint, Record, Ticket},
};
use bytes::BytesMut;
use cpui::Waker;
use std::{
    ffi::{OsStr, OsString},
    io::{Error, ErrorKind, Result},
    path::{Component, Path, PathBuf},
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};
use tokio::runtime::Handle;

fn name(p: &Path) -> &OsStr {
    p.file_name().expect("validated entry")
}
fn parent(p: &Path) -> &Path {
    p.parent().expect("absolute child path")
}
fn shown(p: &Path) -> String {
    display(p.as_os_str())
}

enum Permit {
    Skip,
    Write(Option<Entry>),
}

struct Frame {
    item: Item,
    children: Children,
}

struct Worker<'a> {
    plan: &'a Plan,
    src: Side<'a>,
    dst: Side<'a>,
    report: Report,
    control: Arc<Control>,
    wake: &'a Waker,
    rules: Rules,
    progress: Progress,
    tick: Instant,
    previous: u64,
    first_attempt: bool,
    ticket: Option<Ticket>,
}

pub(super) fn execute(
    plan: Plan,
    control: Arc<Control>,
    rules: Rules,
    prior: Option<Report>,
    wake: &Waker,
    ticket: Option<Ticket>,
) -> Report {
    let first_attempt = prior.is_none();
    let mut report = prior.unwrap_or_default();
    if report.destination.as_os_str().is_empty() {
        report.destination = plan.dst.clone();
    }
    let rt = Handle::current();
    let open = rt.block_on(async {
        plan.check_local_parent()?;
        let stop = async {
            while !control.cancelled.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        tokio::select! {
            result = Transport::transfer(&plan.host, &plan.home) => result,
            _ = stop => Err(Error::other(tr!("已取消连接", "Connection cancelled"))),
        }
    });
    let (connection, sftp) = match open {
        Ok(v) => v,
        Err(err) => {
            report.cancelled = control.cancelled.load(Ordering::Relaxed);
            report.notes.push(Note::Attempt(err.to_string()));
            if report.failures.is_empty() && !report.needs_review() {
                report.failures.push(Item::from(&plan));
            }
            return report;
        }
    };
    let remote = Side::Remote(&sftp);
    let (src, dst) = if plan.upload {
        (Side::Local, remote)
    } else {
        (remote, Side::Local)
    };
    let mut worker = Worker {
        plan: &plan,
        control,
        wake,
        rules,
        report,
        src,
        dst,
        first_attempt,
        ticket,
        progress: Progress {
            destination: plan.dst.clone(),
            total: if plan.entry.kind == Kind::File {
                plan.entry.size
            } else {
                None
            },
            ..Default::default()
        },
        tick: Instant::now(),
        previous: 0,
    };
    worker.run();
    let report = worker.report;
    drop(sftp);
    rt.block_on(connection.finish());
    report
}

impl Worker<'_> {
    fn checkpoint(&self, current: Option<&Checkpoint>) -> Result<()> {
        if let Some(ticket) = &self.ticket {
            let mut plan = self.plan.clone();
            plan.dst = self.report.destination.clone();
            ticket.checkpoint(Record {
                plan,
                current: current.cloned(),
                completed: self.report.completed,
            })?;
        }
        Ok(())
    }

    fn check(&self) -> Result<()> {
        if self.control.cancelled.load(Ordering::Relaxed) {
            Err(Error::new(
                ErrorKind::Interrupted,
                tr!("已取消", "Cancelled"),
            ))
        } else {
            Ok(())
        }
    }
    fn publish(&mut self, stage: fn() -> &'static str, force: bool) {
        self.progress.stage = Some(stage);
        let elapsed = self.tick.elapsed().as_secs_f64();
        if !force && elapsed < 0.125 {
            return;
        }
        if elapsed >= 0.125 {
            let current = self.progress.bytes.saturating_sub(self.previous) as f64 / elapsed;
            self.progress.speed = if self.progress.speed > 0.0 {
                self.progress.speed * 0.6 + current * 0.4
            } else {
                current
            };
            self.previous = self.progress.bytes;
            self.tick = Instant::now();
        }
        *self.control.progress.lock().unwrap() = self.progress.clone();
        self.wake.wake();
    }

    fn run(&mut self) {
        self.publish(|| tr!("准备", "Preparing"), true);
        if let Err(e) = self.plan.check_local_parent() {
            self.report.notes.push(Note::Attempt(e.to_string()));
            if self.report.failures.is_empty() {
                self.report.failures.push(Item::from(self.plan));
            }
            return;
        }
        if let Some((item, temp)) = self.report.review.clone() {
            self.publish(|| tr!("核对中", "Reviewing"), true);
            match self.inspect(&item, temp.as_deref()) {
                Ok(detail) => {
                    self.report.notes.insert(0, Note::Attempt(detail));
                    self.report.review = None;
                    self.report.reviewed = true;
                    self.report.failures.push(item);
                }
                Err(e) => self
                    .report
                    .notes
                    .push(Note::Attempt(trf!("核对失败 · {e}", "Review failed · {e}"))),
            }
            return;
        }
        // The enqueue record must be durable before the first destination mutation.
        if let Err(e) = self.checkpoint(None) {
            self.report.notes.push(Note::Attempt(e.to_string()));
            if self.report.failures.is_empty() {
                self.report.failures.push(Item::from(self.plan));
            }
            return;
        }
        let mut pending = std::mem::take(&mut self.report.failures);
        if self.report.cancelled || self.report.rescan || pending.is_empty() {
            pending = vec![Item {
                src: self.plan.src.clone(),
                dst: self.report.destination.clone(),
            }];
            self.report.completed = 0;
            self.report.bytes = 0;
            self.report.skipped = 0;
            self.report.rescan = false;
        }
        self.report.cancelled = false;
        self.report.reviewed = false;
        self.progress.completed = self.report.completed;
        self.progress.bytes = self.report.bytes;
        self.previous = self.report.bytes;
        self.report.notes.retain(|n| matches!(n, Note::Keep(_)));
        for item in pending {
            if self.report.needs_review() {
                self.report.failures.push(item);
                continue;
            }
            self.walk(item);
            if self.check().is_err() {
                self.report.cancelled = true;
                break;
            }
        }
    }

    // Reconnect and inspect only. Matching sizes cannot authorize a delete or a replay.
    fn inspect(&self, item: &Item, temp: Option<&Path>) -> Result<String> {
        let target = self.dst.folder(parent(&item.dst))?;
        let describe = |p: &Path| -> Result<String> {
            Ok(match target.stat(name(p))? {
                Some(e) => format!(
                    "{} · {:?} · {} B",
                    shown(p),
                    e.kind,
                    e.size
                        .map_or_else(|| tr!("未知", "Unknown").to_owned(), |s| s.to_string())
                ),
                None => trf!("{} · 不存在", "{} · missing", shown(p)),
            })
        };
        let mut detail = trf!("已重新读取 · {}", "Checked · {}", describe(&item.dst)?);
        if let Some(path) = temp {
            detail.push_str(&trf!(
                " · 临时项 {}",
                " · temporary item {}",
                describe(path)?
            ));
        }
        Ok(trf!(
            "{detail} · 未确认内容，请核实后再决定是否重传",
            "{detail} · Verify the contents before deciding whether to retry"
        ))
    }

    fn walk(&mut self, root: Item) {
        let mut stack: Vec<Frame> = Vec::new();
        let mut next = Some(root);
        loop {
            if self.check().is_err() {
                break;
            }
            if let Some(mut item) = next.take() {
                self.progress.discovered += 1;
                self.publish(|| tr!("扫描中", "Scanning"), false);
                match self.process(&mut item, stack.len()) {
                    Ok(Some(children)) => stack.push(Frame { item, children }),
                    Ok(None) => {}
                    Err(e) => {
                        if self.check().is_err() && !self.report.needs_review() {
                            break;
                        }
                        self.report.notes.push(Note::Attempt(format!(
                            "{} → {} · {e}",
                            shown(&item.src),
                            shown(&item.dst)
                        )));
                        if !self.report.needs_review() {
                            self.report.failures.push(item);
                        }
                        if self.report.needs_review() || uncertain(&e) {
                            if !stack.is_empty() {
                                self.report.rescan = true;
                                self.report.notes.push(Note::Attempt(
                                    tr!(
                                        "目录未扫描完，重新执行时请合并并跳过已提交项",
                                        "Scan incomplete. Merge and skip committed items on retry."
                                    )
                                    .into(),
                                ));
                            }
                            break;
                        }
                    }
                }
            }
            let Some(frame) = stack.last_mut() else { break };
            match frame.children.next() {
                Ok(Some(child)) => {
                    next = Some(Item {
                        src: self.plan.source_space().join(&frame.item.src, &child),
                        dst: self.plan.target_space().join(&frame.item.dst, &child),
                    })
                }
                Ok(None) => {
                    stack.pop();
                }
                Err(e) => {
                    self.report.notes.push(Note::Attempt(trf!(
                        "读取目录 {} · {e}",
                        "Reading directory {} · {e}",
                        shown(&frame.item.src)
                    )));
                    self.report.failures.push(stack.pop().unwrap().item);
                }
            }
        }
    }

    fn skip(&mut self, item: &Item, reason: &str) {
        self.report.skipped += 1;
        self.report.notes.push(Note::Keep(trf!(
            "跳过 {} · {reason}",
            "Skipped {} · {reason}",
            shown(&item.src)
        )));
    }

    fn done(&mut self, bytes: u64) {
        self.report.completed += 1;
        self.report.bytes += bytes;
        self.progress.completed = self.report.completed;
        self.progress.bytes = self.report.bytes;
    }

    fn decide(&mut self, item: &Item, from: &Entry, to: &Entry) -> Result<Decision> {
        let kind = match (from.kind, to.kind) {
            (Kind::File, Kind::File) => Collision::File,
            (Kind::Directory, Kind::Directory) => Collision::Directory,
            _ => Collision::Other,
        };
        let rule = || self.rules.lock().unwrap().get(&kind).copied();
        if let Some(d) = rule() {
            return Ok(d);
        }
        let prompt = Arc::new(Conflict {
            kind,
            src: item.src.clone(),
            dst: item.dst.clone(),
            from: from.clone(),
            to: to.clone(),
        });
        self.progress.conflict = Some(prompt.clone());
        self.publish(|| tr!("等待处理", "Waiting"), true);
        let decision = loop {
            self.check()?;
            let answer = self
                .control
                .answer
                .lock()
                .unwrap()
                .take()
                .and_then(|(c, d)| Arc::ptr_eq(&c, &prompt).then_some(d));
            if let Some(d) = answer.or_else(|| self.rules.lock().unwrap().get(&kind).copied())
                && kind.accepts(d)
            {
                break d;
            }
            std::thread::sleep(Duration::from_millis(40));
        };
        self.progress.conflict = None;
        self.publish(|| tr!("准备", "Preparing"), true);
        Ok(decision)
    }

    // Resolve conflicts before creating a temporary file or mutating the target.
    fn authorize(&mut self, item: &mut Item, from: &Entry, dst: &Folder<'_>) -> Result<Permit> {
        let mut existing = dst.stat(name(&item.dst))?;
        // Identical spelling on disjoint machines is common. A missing target
        // cannot be the source itself, but do not merge a possibly shared tree.
        if (item.src == item.dst && existing.is_some())
            || (from.kind == Kind::Directory
                && item.dst != item.src
                && item.dst.starts_with(&item.src))
        {
            return Err(Error::other(tr!(
                "两端路径相同或嵌套，无法排除共享挂载上的自复制",
                "Paths overlap. Copying could overwrite the source on shared storage."
            )));
        }
        if let Some(to) = &existing {
            match self.decide(item, from, to)? {
                Decision::Skip => {
                    self.skip(item, tr!("同名", "Name conflict"));
                    return Ok(Permit::Skip);
                }
                Decision::KeepBoth => {
                    item.dst = numbered(
                        self.plan.target_space(),
                        dst,
                        &item.dst,
                        from.kind == Kind::Directory,
                        || self.check(),
                    )?;
                    if item.src == self.plan.src {
                        self.report.destination = item.dst.clone();
                        self.progress.destination = item.dst.clone();
                        self.checkpoint(None)?;
                    }
                    existing = None;
                }
                Decision::Replace | Decision::Merge => {}
            }
        }
        Ok(Permit::Write(existing))
    }

    fn process(&mut self, item: &mut Item, depth: usize) -> Result<Option<Children>> {
        if depth > 128 {
            return Err(Error::other(tr!(
                "超过 128 层目录限制",
                "Directory depth exceeds 128 levels"
            )));
        }
        self.plan.check_local_parent()?;
        if !self.plan.upload {
            crate::platform::destination_name(name(&item.dst))?;
        }
        let src = self.src.folder(parent(&item.src))?;
        let from = src
            .stat(name(&item.src))?
            .ok_or_else(|| Error::other(tr!("源项目不存在", "Source item not found")))?;
        if self.first_attempt && item.src == self.plan.src && from != self.plan.entry {
            return Err(Error::other(tr!(
                "入队后源项目发生变化，请重试",
                "Source changed after queuing. Retry."
            )));
        }
        if matches!(from.kind, Kind::Unknown | Kind::Unsupported) {
            self.skip(
                item,
                tr!("特殊文件或未知类型", "Special file or unknown type"),
            );
            return Ok(None);
        }
        let dst = self.dst.folder(parent(&item.dst))?;
        let Permit::Write(existing) = self.authorize(item, &from, &dst)? else {
            return Ok(None);
        };
        self.check()?;
        src.recheck(parent(&item.src))?;
        dst.recheck(parent(&item.dst))?;
        if src.stat(name(&item.src))?.as_ref() != Some(&from)
            || dst.stat(name(&item.dst))? != existing
        {
            return Err(Error::other(tr!(
                "源或目标在准备期间变化，请重试",
                "Source or destination changed during preparation. Retry."
            )));
        }
        match from.kind {
            Kind::Directory => {
                let reader = src.children(&from.name)?;
                if existing.is_none() {
                    let result = dst.mkdir(name(&item.dst));
                    self.mutation(item, None, result)?;
                    self.done(0);
                }
                return Ok(Some(reader));
            }
            Kind::Link => {
                let text = src.read_link(&from.name)?;
                let level = item
                    .src
                    .strip_prefix(&self.plan.src)
                    .unwrap()
                    .components()
                    .count();
                if !safe_link(&text, level) {
                    self.skip(
                        item,
                        tr!(
                            "链接可能指向目标树之外",
                            "Link may point outside the destination tree"
                        ),
                    );
                } else {
                    let result = dst.symlink(&text, name(&item.dst));
                    match self.mutation(item, None, result) {
                        Ok(()) => self.done(0),
                        Err(e) if e.kind() == ErrorKind::Unsupported => {
                            self.skip(item, tr!("不支持符号链接", "Symbolic links unsupported"))
                        }
                        Err(e) => return Err(e),
                    }
                }
            }
            Kind::File => self.file(item, &src, &dst, &from, existing)?,
            _ => unreachable!(),
        }
        Ok(None)
    }

    fn mutation<T>(&mut self, item: &Item, temp: Option<&Path>, result: Result<T>) -> Result<T> {
        if result.as_ref().is_err_and(uncertain) {
            self.report.review = Some((item.clone(), temp.map(Path::to_owned)));
            if let Some(path) = temp {
                self.report.notes.push(Note::Keep(trf!(
                    "请检查临时项 {}",
                    "Check temporary item {}",
                    shown(path)
                )));
            }
        }
        result
    }

    fn file(
        &mut self,
        item: &Item,
        src: &Folder<'_>,
        dst: &Folder<'_>,
        from: &Entry,
        existing: Option<Entry>,
    ) -> Result<()> {
        let mut reader = src.open(&from.name)?;
        if reader.stat(&from.name)? != *from {
            return Err(Error::other(tr!("源文件已变化", "Source file changed")));
        }
        let temp = self
            .plan
            .target_space()
            .replace_name(&item.dst, &crate::platform::temporary_name()?);
        self.check()?;
        let mut checkpoint = Checkpoint {
            review_required: false,
            source: item.src.clone(),
            destination: item.dst.clone(),
            temporary: temp.clone(),
            confirmed: 0,
            source_entry: from.clone(),
        };
        self.checkpoint(Some(&checkpoint))?;
        self.check()?;
        let mut writer = self.mutation(item, Some(&temp), dst.create(name(&temp)))?;
        let streamed = self.stream(&mut reader, &mut writer, from, &mut checkpoint);
        // Compare the open handle to the directory entry before either publishing
        // or cleaning it. Only the local side exposes a stable inode identifier.
        let owned = writer.stat(name(&temp));
        let close_in = reader.close();
        let close_out = writer.close();
        let result = (|| {
            self.mutation(item, Some(&temp), close_out)?;
            let size = if self.plan.upload {
                self.mutation(item, Some(&temp), streamed)?
            } else {
                streamed?
            };
            close_in?;
            self.check()?;
            self.publish(|| tr!("校验中", "Verifying"), false);
            self.plan.check_local_parent()?;
            src.recheck(parent(&item.src))?;
            dst.recheck(parent(&item.dst))?;
            if src.stat(&from.name)?.as_ref() != Some(from) || from.size.is_some_and(|n| n != size)
            {
                return Err(Error::other(tr!(
                    "传输期间源文件发生变化",
                    "Source file changed during transfer"
                )));
            }
            let staged = dst
                .stat(name(&temp))?
                .ok_or_else(|| Error::other(tr!("临时文件丢失", "Temporary file missing")))?;
            if owned.as_ref().ok() != Some(&staged)
                || staged.kind != Kind::File
                || staged.size != Some(size)
            {
                return Err(Error::other(tr!(
                    "目标长度校验失败",
                    "Destination length mismatch"
                )));
            }
            if dst.stat(name(&item.dst))? != existing {
                return Err(Error::other(tr!(
                    "提交前目标变化，未覆盖，请重试",
                    "Destination changed before commit. Nothing overwritten. Retry."
                )));
            }
            self.check()?;
            self.publish(|| tr!("提交中", "Committing"), false);
            let linked = self.mutation(
                item,
                Some(&temp),
                dst.commit(name(&temp), name(&item.dst), existing.is_some()),
            )?;
            self.done(size);
            Ok(linked)
        })();
        if !matches!(result, Ok(false)) && self.report.review.is_none() {
            let cleanup = || -> Result<()> {
                dst.recheck(parent(&item.dst))?;
                let current = dst.stat(name(&temp))?;
                if current.is_none() {
                    return Ok(());
                }
                if current.as_ref() != owned.as_ref().ok() {
                    return Err(Error::other(tr!(
                        "无法确认临时文件身份",
                        "Cannot verify temporary file identity"
                    )));
                }
                dst.remove_temp(name(&temp))
            };
            if let Err(e) = cleanup() {
                self.report.notes.push(Note::Keep(trf!(
                    "请检查临时项 {} · {e}",
                    "Check temporary item {} · {e}",
                    shown(&temp)
                )));
            }
        }
        result.map(|_| ())
    }

    fn stream(
        &mut self,
        reader: &mut Stream,
        writer: &mut Stream,
        from: &Entry,
        checkpoint: &mut Checkpoint,
    ) -> Result<u64> {
        let mut buf = BytesMut::with_capacity(io::BLOCK);
        let mut size = 0u64;
        let mut last = Instant::now();
        writer.restrict()?;
        self.publish(|| tr!("传输中", "Transferring"), false);
        loop {
            self.check()?;
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            if from.size.is_some_and(|limit| size + n as u64 > limit) {
                return Err(Error::other(tr!(
                    "源文件长度已增加",
                    "Source file grew during transfer"
                )));
            }
            self.check()?;
            writer.write(&buf)?;
            size += n as u64;
            if self.ticket.is_some()
                && (size - checkpoint.confirmed >= 4 * 1024 * 1024
                    || last.elapsed() >= Duration::from_secs(1))
            {
                checkpoint.confirmed = size;
                self.checkpoint(Some(checkpoint))?;
                last = Instant::now();
            }
            self.progress.bytes = self.report.bytes + size;
            self.publish(|| tr!("传输中", "Transferring"), false);
        }
        self.check()?;
        if let Err(e) = writer.attributes(from) {
            if uncertain(&e) {
                return Err(e);
            }
            self.report.notes.push(Note::Keep(trf!(
                "{} · 属性未保留 · {e}",
                "{} · Attributes not preserved · {e}",
                display(&from.name)
            )));
        }
        writer.sync()?;
        if checkpoint.confirmed != size {
            checkpoint.confirmed = size;
            self.checkpoint(Some(checkpoint))?;
        }
        Ok(size)
    }
}

fn numbered(
    space: crate::paths::Space,
    dir: &Folder<'_>,
    path: &Path,
    is_dir: bool,
    check: impl Fn() -> Result<()>,
) -> Result<PathBuf> {
    let base = if is_dir {
        name(path)
    } else {
        path.file_stem().unwrap()
    };
    for n in 1..=10000 {
        check()?;
        let mut candidate = OsString::from(base);
        candidate.push(format!(" ({n})"));
        if !is_dir && let Some(ext) = path.extension() {
            candidate.push(".");
            candidate.push(ext);
        }
        if dir.stat(&candidate)?.is_none() {
            return Ok(space.replace_name(path, &candidate));
        }
    }
    Err(Error::other(tr!(
        "无法找到空闲文件名",
        "No available filename"
    )))
}

fn safe_link(text: &Path, level: usize) -> bool {
    if level == 0 || text.as_os_str().is_empty() {
        return false;
    }
    let mut depth = level - 1;
    for part in text.components() {
        match part {
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            Component::ParentDir if depth > 0 => depth -= 1,
            _ => return false,
        }
    }
    true
}
