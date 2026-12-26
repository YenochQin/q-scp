//! rsync is a data mover only. Selection, conflict resolution, verification and
//! final publication remain under the same rules as the SFTP worker.
use super::{Permit, Worker, name, parent, shown};
use crate::{
    directory::{Entry, Kind},
    state::Checkpoint,
    transfer::{Backend, Item, Route, io::Folder, rsync},
};
use std::{
    collections::HashSet,
    io::{Error, ErrorKind, Result},
    path::Path,
};

struct Candidate {
    root: Entry,
    files: Vec<Entry>,
}

struct Approved {
    item: Item,
    src: Entry,
    old: Option<Entry>,
}

fn invalid(msg: &str) -> Error {
    Error::new(ErrorKind::Unsupported, msg)
}

fn ordinary(entry: &Entry) -> bool {
    entry.kind == Kind::File
        && entry.size.is_some()
        && entry.mode.is_some()
        && entry
            .modified
            .is_some_and(|(t, _)| u32::try_from(t).is_ok())
}

impl Worker<'_> {
    fn selected(&mut self, actual: Option<Backend>, reason: String) {
        let route = Route { actual, reason };
        self.progress.route = route.clone();
        self.report.route = route;
        self.publish("准备", true);
    }

    // Returning false is the only path to the SFTP walker. It is reachable
    // solely before authorizing conflicts or creating any destination object.
    pub(super) fn route(&mut self, pending: &[Item]) -> bool {
        let mode = self.plan.backend;
        if mode == Backend::Sftp {
            self.selected(Some(Backend::Sftp), "指定 SFTP".into());
            return false;
        }
        let Some(item) = pending.first() else {
            return true;
        };
        let candidate = if pending.len() != 1 || item.src != self.plan.src {
            Err(invalid("仅重试部分子项，需逐项传输"))
        } else {
            self.publish("检查 rsync", true);
            self.preflight(item, mode)
        };
        match candidate {
            Err(_) if self.check().is_err() => {
                self.report.cancelled = true;
                true
            }
            Err(e) if mode == Backend::Auto => {
                self.selected(Some(Backend::Sftp), format!("自动选择 SFTP · {e}"));
                false
            }
            Err(e) => {
                self.selected(None, format!("rsync 不可用 · {e}"));
                self.report.notes.push(self.report.route.reason.clone());
                self.report.failures.extend_from_slice(pending);
                self.report.offer_sftp = true;
                true
            }
            Ok(candidate) => {
                let why = if mode == Backend::Auto && candidate.root.kind == Kind::File {
                    "自动 · 32 MiB 及以上普通文件上传"
                } else if mode == Backend::Auto {
                    "自动 · 单层小文件目录批量传输"
                } else {
                    "指定 rsync · 两端程序与路径检查通过"
                };
                self.selected(Some(Backend::Rsync), why.into());
                if let Err(e) = self.accelerate(item.clone(), candidate) {
                    self.report.notes.push(e.to_string());
                    if self.check().is_err() {
                        self.report.cancelled = true;
                    }
                    if !self.report.needs_review() {
                        let retry = Item {
                            src: item.src.clone(),
                            dst: self.report.destination.clone(),
                        };
                        if self.report.completed > 0 {
                            self.report.review = Some((retry, None));
                            self.report.rescan = true;
                        } else {
                            self.report.failures.push(retry);
                        }
                    }
                }
                true
            }
        }
    }

    fn preflight(&mut self, item: &Item, mode: Backend) -> Result<Candidate> {
        self.check()?;
        if mode == Backend::Auto
            && self.plan.entry.kind != Kind::Directory
            && !(self.plan.upload
                && self.plan.entry.kind == Kind::File
                && self.plan.entry.size.is_some_and(|v| v >= 32 * 1024 * 1024))
        {
            return Err(invalid("单文件下载或小于 32 MiB 的上传优先 SFTP"));
        }
        let source = self.src.folder(parent(&item.src))?;
        let dst = self.dst.folder(parent(&item.dst))?;
        let root = source
            .stat(name(&item.src))?
            .ok_or_else(|| Error::other("源项目不存在"))?;
        if self.first_attempt && root != self.plan.entry {
            return Err(Error::other("入队后源项目发生变化"));
        }
        let mut files = Vec::new();
        if root.kind == Kind::Directory {
            let mut children = source.children(&root.name)?;
            let folder = self.src.folder(&item.src)?;
            while let Some(n) = children.next()? {
                self.check()?;
                if files.len() >= rsync::MAX_FILES {
                    return Err(invalid("超出 10000 项清单限制"));
                }
                let e = folder
                    .stat(&n)?
                    .ok_or_else(|| Error::other("扫描时源项目消失"))?;
                if !ordinary(&e) {
                    return Err(invalid("嵌套目录、链接、特殊文件或属性不完整"));
                }
                files.push(e);
            }
            if files.is_empty() {
                return Err(invalid("空目录无需 rsync"));
            }
            if mode == Backend::Auto
                && (files.len() < 100 || files.iter().any(|e| e.size.unwrap_or(u64::MAX) > 16384))
            {
                return Err(invalid(
                    "自动加速限 100 至 10000 个文件、单个不超过 16 KiB 的单层目录",
                ));
            }
            if self.plan.upload {
                rsync::check_path(&item.dst)?;
            }
            files.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        } else if !ordinary(&root) {
            return Err(invalid("源类型或属性不支持 rsync"));
        }
        let remote = if self.plan.upload { self.dst } else { self.src };
        let dir = if self.plan.upload {
            if root.kind == Kind::Directory
                && dst
                    .stat(name(&item.dst))?
                    .is_some_and(|e| e.kind == Kind::Directory)
            {
                item.dst.as_path()
            } else {
                parent(&item.dst)
            }
        } else if root.kind == Kind::Directory {
            item.src.as_path()
        } else {
            parent(&item.src)
        };
        let target = &self.plan.host.target;
        rsync::local(&self.plan.host, &self.control)?;
        rsync::verify(target, remote, dir, &self.control)?;
        Ok(Candidate { root, files })
    }

    fn accelerate(&mut self, mut item: Item, candidate: Candidate) -> Result<()> {
        let Candidate { root, files } = candidate;
        let source = self.src.folder(parent(&item.src))?;
        let dest = self.dst.folder(parent(&item.dst))?;
        self.progress.discovered = 1 + files.len();
        let Permit::Write(old) = self.authorize(&mut item, &root, &dest)? else {
            return Ok(());
        };
        self.check()?;
        self.local_identity()?;
        source.recheck(parent(&item.src))?;
        dest.recheck(parent(&item.dst))?;
        if source.stat(&root.name)?.as_ref() != Some(&root) || dest.stat(name(&item.dst))? != old {
            return Err(Error::other("源或目标在准备期间变化"));
        }
        let mut approved = Vec::new();
        if root.kind == Kind::Directory {
            if old.is_none() {
                self.mutation(&item, None, dest.mkdir(name(&item.dst)))?;
                self.done(0);
            }
            let target = self.dst.folder(&item.dst)?;
            let mut reserved: HashSet<_> = files.iter().map(|e| e.name.clone()).collect();
            for src in files {
                self.check()?;
                let mut child = Item {
                    src: item.src.join(&src.name),
                    dst: item.dst.join(&src.name),
                };
                if let Permit::Write(old) = self.authorize(&mut child, &src, &target)? {
                    if name(&child.dst) != src.name && !reserved.insert(name(&child.dst).to_owned())
                    {
                        return Err(Error::other("自动编号与另一源项目同名，请改名后重试"));
                    }
                    approved.push(Approved {
                        item: child,
                        src,
                        old,
                    });
                }
            }
        } else {
            approved.push(Approved {
                item: item.clone(),
                src: root,
                old,
            });
        }
        if approved.is_empty() {
            return Ok(());
        }
        let src_path = parent(&approved[0].item.src);
        let dst_path = parent(&approved[0].item.dst);
        let src = self.src.folder(src_path)?;
        let dst = self.dst.folder(dst_path)?;
        let mut basis = false;
        let mut renamed = false;
        for f in &approved {
            self.check()?;
            if src.stat(&f.src.name)?.as_ref() != Some(&f.src)
                || dst.stat(name(&f.item.dst))? != f.old
            {
                return Err(Error::other("清单中的源或目标发生变化"));
            }
            basis |= f.old.is_some();
            renamed |= name(&f.item.dst) != f.src.name;
        }
        let nonce = getrandom::u64().map_err(|_| Error::other("无法生成暂存目录名"))?;
        let stage = dst_path.join(format!(".q-scp-{nonce:016x}.rsync"));
        let first = &approved[0];
        let checkpoint = Checkpoint {
            backend: Backend::Rsync,
            source: first.item.src.clone(),
            destination: first.item.dst.clone(),
            temporary: stage.clone(),
            source_entry: first.src.clone(),
            confirmed: 0,
        };
        self.checkpoint(Some(&checkpoint))?;
        self.check()?;
        dst.recheck(dst_path)?;
        self.mutation(&first.item, Some(&stage), dst.mkdir(name(&stage)))?;
        let result = self.move_files(&src, &dst, &stage, &approved, basis && !renamed);
        if let Err(err) = result {
            self.report.rescan = true;
            self.report.review = Some((first.item.clone(), Some(stage.clone())));
            self.report.notes.push(format!(
                "rsync 已开始，需核对目标和暂存目录 {} · {err}",
                shown(&stage)
            ));
            return Err(Error::other("未自动切换后端"));
        }
        if dst
            .recheck(dst_path)
            .and_then(|_| dst.remove_empty(name(&stage)))
            .is_err()
        {
            self.report
                .notes
                .push(format!("请检查暂存目录 {}", shown(&stage)));
        }
        Ok(())
    }

    fn move_files(
        &mut self,
        src: &Folder<'_>,
        dst: &Folder<'_>,
        stage_path: &Path,
        approved: &[Approved],
        basis: bool,
    ) -> Result<()> {
        let src_path = parent(&approved[0].item.src);
        let dst_path = parent(&approved[0].item.dst);
        let stage = self.dst.folder(stage_path)?;
        let target = &self.plan.host.target;
        let (local, remote) = if self.plan.upload {
            // A second probe must see the random directory created through SFTP.
            rsync::verify(target, self.dst, stage_path, &self.control)?;
            (src.base(), stage_path)
        } else {
            (stage.base(), src_path)
        };
        src.recheck(src_path)?;
        self.local_identity()?;
        self.check()?;
        self.progress.total = approved
            .iter()
            .try_fold(0u64, |n, f| n.checked_add(f.src.size?));
        self.publish("rsync 传输中", true);
        let mut stats = rsync::transfer(
            target,
            self.plan.upload,
            local,
            remote,
            approved.iter().map(|f| f.src.name.as_os_str()),
            basis,
            &self.control,
        )?;
        self.publish("核对暂存文件", true);
        src.recheck(src_path)?;
        dst.recheck(dst_path)?;
        stage.recheck(stage_path)?;
        // Verify the complete selected set before the first visible file commit.
        let mut staged = Vec::with_capacity(approved.len());
        for f in approved {
            self.check()?;
            let entry = stage
                .stat(&f.src.name)?
                .ok_or_else(|| Error::other("rsync 缺少预期文件"))?;
            if entry.kind != Kind::File
                || entry.size != f.src.size
                || entry.mode != f.src.mode
                || entry.modified.map(|v| v.0) != f.src.modified.map(|v| v.0)
            {
                return Err(Error::other(format!(
                    "暂存文件类型、长度或属性不符 · {}",
                    shown(&f.item.dst)
                )));
            }
            staged.push(entry);
        }
        self.publish("逐项提交", true);
        for (f, entry) in approved.iter().zip(staged) {
            self.check()?;
            self.local_identity()?;
            // Revalidate the remote chain before every publish, including its stage.
            if self.plan.upload {
                stage.verify_mapping(stage_path)?;
            } else {
                src.verify_mapping(src_path)?;
            }
            if src.stat(&f.src.name)?.as_ref() != Some(&f.src)
                || stage.stat(&f.src.name)?.as_ref() != Some(&entry)
                || dst.stat(name(&f.item.dst))? != f.old
            {
                return Err(Error::other(format!(
                    "提交前源、暂存或目标发生变化 · {}",
                    shown(&f.item.dst)
                )));
            }
            let unchanged = basis
                && stats.identical.contains(&f.src.name)
                && f.old.as_ref().is_some_and(|e| {
                    e.kind == Kind::File
                        && e.size == entry.size
                        && e.mode == entry.mode
                        && e.modified.map(|v| v.0) == entry.modified.map(|v| v.0)
                });
            if unchanged {
                stage.remove_temp(&f.src.name)?;
                self.report.unchanged += 1;
                self.done(0);
            } else {
                let linked =
                    dst.commit_from(&stage, &f.src.name, name(&f.item.dst), f.old.is_some())?;
                self.done(entry.size.unwrap());
                if linked {
                    stage.remove_temp(&f.src.name)?;
                }
            }
            self.publish("逐项提交", false);
        }
        stats.identical = HashSet::new();
        self.report.stats = Some(stats);
        Ok(())
    }
}
