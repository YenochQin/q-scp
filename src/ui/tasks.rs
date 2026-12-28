use crate::{
    directory::{Entry, Kind, display},
    transfer::{Collision, Decision, Job, Progress, Queue},
};
use cpui::Ui;
use std::{path::Path, time::UNIX_EPOCH};

fn path(p: &Path) -> String {
    display(p.as_os_str())
}
fn bytes(n: u64) -> String {
    if n < 1024 {
        format!("{n} B")
    } else if n < 1024 * 1024 {
        format!("{:.1} KiB", n as f64 / 1024.)
    } else {
        format!("{:.1} MiB", n as f64 / 1048576.)
    }
}
fn metadata(e: &Entry) -> String {
    let kind = match e.kind {
        Kind::Directory => tr!("目录", "Directory"),
        Kind::File => tr!("文件", "File"),
        Kind::Link => tr!("符号链接", "Symbolic link"),
        _ => tr!("其他", "Other"),
    };
    let size = e
        .size
        .map(bytes)
        .unwrap_or_else(|| tr!("未知", "Unknown").into());
    let modified = e
        .modified
        .map(|(t, _)| timestamp(t))
        .unwrap_or_else(|| tr!("未知", "Unknown").into());
    format!("{kind} · {size} · {modified}")
}

fn timestamp(t: i64) -> String {
    chrono::DateTime::from_timestamp(t, 0)
        .map(|v| v.format("%Y-%m-%d %H:%M:%S UTC").to_string())
        .unwrap_or_else(|| tr!("未知", "Unknown").into())
}

fn summary(job: &Job, p: &Progress) -> String {
    if let Some(r) = &job.result {
        let mut status = trf!(
            "{} · 完成 {} · {}",
            "{} · {} completed · {}",
            r.label(),
            r.completed,
            bytes(r.bytes)
        );
        if r.skipped > 0 {
            status.push_str(&trf!(" · 跳过 {}", " · {} skipped", r.skipped));
        }
        if r.failed_count() > 0 {
            status.push_str(&trf!(" · 失败 {}", " · {} failed", r.failed_count()));
        }
        return status;
    }
    if job.cancelling() {
        return tr!("取消中…", "Cancelling…").into();
    }
    let Some(stage) = p.stage else {
        return if job.started.is_some() {
            tr!("连接中", "Connecting")
        } else {
            tr!("排队中", "Queued")
        }
        .into();
    };
    if p.conflict.is_some() {
        return tr!(
            "同名冲突 · 请选择处理方式",
            "Name conflict · Choose an action"
        )
        .into();
    }
    let mut s = format!("{} · {}", stage(), bytes(p.bytes));
    if let Some(n) = p.total {
        s.push_str(&format!(" / {}", bytes(n)));
    } else {
        s.push_str(&trf!(
            " · 完成 {}/{} 项",
            " · {}/{} completed",
            p.completed,
            p.discovered
        ));
    }
    if p.speed > 0.0 {
        s.push_str(&format!(" · {}/s", bytes(p.speed as u64)));
        if let Some(n) = p.total
            && n > p.bytes
        {
            s.push_str(&trf!(
                " · 剩余 {:.0} 秒",
                " · {:.0} s left",
                (n - p.bytes) as f64 / p.speed
            ));
        }
    }
    s
}

fn line(ui: &mut Ui<'_>, v: String) {
    ui.text(&v).w_fill().text_sm().truncate().tooltip(&v);
}

fn draw_job(ui: &mut Ui<'_>, job: &mut Job) {
    let p = job.progress();
    let conflict = job.active() && p.conflict.is_some() && !job.cancelling();
    ui.column()
        .w_fill()
        .gap(4)
        .p(6)
        .bordered()
        .rounded_md()
        .children(|ui| {
            ui.row().w_fill().gap(7).items_center().children(|ui| {
                let dir = if job.plan.upload {
                    tr!("上传 →", "Upload →")
                } else {
                    tr!("← 下载", "← Download")
                };
                let ink = if conflict {
                    ui.theme().danger
                } else {
                    ui.theme().accent
                };
                ui.text(dir).text_color(ink).text_sm();
                let name = display(&job.plan.entry.name);
                ui.text(&name).w_fill().truncate().tooltip(&name);
                let host = &job.plan.host.address;
                ui.text(host)
                    .w(125)
                    .truncate()
                    .muted()
                    .text_sm()
                    .tooltip(host);
                let label = summary(job, &p);
                let width = if ui.window_size().0 < 960. { 206 } else { 330 };
                ui.text(&label)
                    .w(width)
                    .text_sm()
                    .truncate()
                    .tooltip(&label);
                if ui
                    .button(if job.expanded {
                        tr!("收起", "Hide")
                    } else {
                        tr!("详情", "Details")
                    })
                    .small()
                    .ghost()
                    .clicked()
                {
                    job.expanded = !job.expanded;
                }
                if job.active() {
                    if ui
                        .button(tr!("取消", "Cancel"))
                        .small()
                        .outline()
                        .disabled(job.cancelling())
                        .clicked()
                    {
                        job.cancel();
                    }
                } else if let Some(r) = &job.result {
                    let button = if r.needs_review() {
                        Some(tr!("核对", "Review"))
                    } else if r.retryable() {
                        Some(if r.cancelled {
                            tr!("重新传输", "Restart")
                        } else {
                            tr!("重试", "Retry")
                        })
                    } else {
                        None
                    };
                    if let Some(text) = button
                        && ui.button(text).small().primary().clicked()
                    {
                        job.retry();
                        ui.request_repaint();
                    }
                }
            });
            if conflict && let Some(c) = &p.conflict {
                line(
                    ui,
                    trf!(
                        "源    {}  ·  {}",
                        "Source    {}  ·  {}",
                        path(&c.src),
                        metadata(&c.from)
                    ),
                );
                line(
                    ui,
                    trf!(
                        "目标  {}  ·  {}",
                        "Destination  {}  ·  {}",
                        path(&c.dst),
                        metadata(&c.to)
                    ),
                );
                ui.row().gap(8).items_center().children(|ui| {
                    ui.checkbox(
                        &mut job.apply_all,
                        tr!("本批次同类冲突", "Apply to similar conflicts in this batch"),
                    );
                    if ui.button(tr!("跳过", "Skip")).small().outline().clicked() {
                        job.respond(c, Decision::Skip);
                    }
                    if ui
                        .button(tr!("保留两者", "Keep both"))
                        .small()
                        .outline()
                        .clicked()
                    {
                        job.respond(c, Decision::KeepBoth);
                    }
                    match c.kind {
                        Collision::File => {
                            if ui
                                .button(tr!("覆盖文件", "Overwrite"))
                                .small()
                                .danger()
                                .clicked()
                            {
                                job.respond(c, Decision::Replace);
                            }
                        }
                        Collision::Directory => {
                            if ui
                                .button(tr!("合并目录", "Merge"))
                                .small()
                                .primary()
                                .clicked()
                            {
                                job.respond(c, Decision::Merge);
                            }
                        }
                        Collision::Other => {
                            ui.text(tr!(
                                "类型不同或链接，不能覆盖",
                                "Cannot overwrite a link or a different type"
                            ))
                            .muted()
                            .text_sm();
                        }
                    }
                });
            }
            if job.expanded {
                let started = job
                    .started
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| timestamp(d.as_secs() as i64))
                    .unwrap_or_else(|| tr!("未开始", "Not started").into());
                let mut dst = &p.destination;
                if let Some(r) = &job.result {
                    dst = &r.destination;
                }
                if dst.as_os_str().is_empty() {
                    dst = &job.plan.dst;
                }
                line(
                    ui,
                    trf!(
                        "SFTP · 批次 {} · 第 {} 次 · {} · {}",
                        "SFTP · Batch {} · Attempt {} · {} · {}",
                        job.batch,
                        job.attempts,
                        started,
                        job.plan.host.address
                    ),
                );
                line(ui, trf!("源    {}", "Source    {}", path(&job.plan.src)));
                line(ui, trf!("目标  {}", "Destination  {}", path(dst)));
            }
            if let Some(r) = &job.result {
                for note in r
                    .notes
                    .iter()
                    .take(if job.expanded { usize::MAX } else { 1 })
                {
                    line(ui, note.text().to_owned());
                }
            }
        });
}

pub(super) fn draw(ui: &mut Ui<'_>, queue: &mut Queue) {
    let count = queue.jobs.iter().filter(|j| j.active()).count();
    let mut speed = 0.;
    let mut conflicts = 0;
    for job in queue
        .jobs
        .iter()
        .filter(|j| j.active() && j.started.is_some())
    {
        let p = job.progress();
        speed += p.speed;
        conflicts += usize::from(p.conflict.is_some());
    }
    ui.row().w_fill().gap(12).items_center().children(|ui| {
        if ui
            .button(if queue.collapsed {
                tr!("展开任务", "Show tasks")
            } else {
                tr!("收起任务", "Hide tasks")
            })
            .small()
            .outline()
            .clicked()
        {
            queue.collapsed = !queue.collapsed;
        }
        ui.text(trf!(
            "传输  ·  活动 {count}  ·  冲突 {conflicts}  ·  {}/s",
            "Transfers  ·  {count} active  ·  {conflicts} conflicts  ·  {}/s",
            bytes(speed as u64)
        ))
        .text_sm();
        ui.spacer();
        if ui
            .button(tr!("清除成功项", "Clear completed"))
            .small()
            .ghost()
            .clicked()
        {
            queue.jobs.retain(|j| {
                !j.result
                    .as_ref()
                    .is_some_and(|r| r.notes.is_empty() && !r.retryable() && !r.needs_review())
            });
        }
        if ui
            .button(tr!("全部取消", "Cancel all"))
            .small()
            .outline()
            .disabled(count == 0)
            .clicked()
        {
            queue.cancel_all();
        }
    });
    if !queue.collapsed {
        let h = (ui.window_size().1 * 0.27).clamp(94., 230.);
        let count = queue.jobs.len();
        ui.list(count)
            .w(cpui::Sizing::FILL)
            .h(h)
            .estimated_row_height(46)
            .row_key(|n| {
                let job = &queue.jobs[count - 1 - n];
                (job.batch, job.plan.src.clone())
            })
            .show(|ui, n| {
                ui.column()
                    .w_fill()
                    .pb(5)
                    .children(|ui| draw_job(ui, &mut queue.jobs[count - 1 - n]));
            });
    }
}
