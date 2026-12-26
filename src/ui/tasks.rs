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
        Kind::Directory => "目录",
        Kind::File => "文件",
        Kind::Link => "符号链接",
        _ => "其他",
    };
    let size = e.size.map(bytes).unwrap_or_else(|| "未知".into());
    let modified = e
        .modified
        .map(|(t, _)| timestamp(t))
        .unwrap_or_else(|| "未知".into());
    format!("{kind} · {size} · {modified}")
}

fn timestamp(t: i64) -> String {
    chrono::DateTime::from_timestamp(t, 0)
        .map(|v| v.format("%Y-%m-%d %H:%M:%S UTC").to_string())
        .unwrap_or_else(|| "未知".into())
}

fn summary(job: &Job, p: &Progress) -> String {
    if let Some(r) = &job.result {
        let mut status = format!("{} · 完成 {} · {}", r.label(), r.completed, bytes(r.bytes));
        if r.unchanged > 0 {
            status.push_str(&format!(" · 未变化 {}", r.unchanged));
        }
        if r.skipped > 0 {
            status.push_str(&format!(" · 跳过 {}", r.skipped));
        }
        if r.failed_count() > 0 {
            status.push_str(&format!(" · 失败 {}", r.failed_count()));
        }
        return status;
    }
    if job.cancelling() {
        return "取消中…".into();
    }
    if p.stage.is_empty() {
        return if job.started.is_some() {
            "连接中"
        } else {
            "排队中"
        }
        .into();
    }
    if p.conflict.is_some() {
        return "同名冲突 · 请选择处理方式".into();
    }
    if let Some(done) = p.estimated {
        return format!(
            "rsync 预估 {} / {}",
            bytes(done),
            bytes(p.total.unwrap_or_default())
        );
    }
    let mut s = format!("{} · {}", p.stage, bytes(p.bytes));
    if let Some(n) = p.total {
        s.push_str(&format!(" / {}", bytes(n)));
    } else {
        s.push_str(&format!(" · 完成 {}/{} 项", p.completed, p.discovered));
    }
    if p.speed > 0.0 {
        s.push_str(&format!(" · {}/s", bytes(p.speed as u64)));
        if let Some(n) = p.total
            && n > p.bytes
        {
            s.push_str(&format!(" · 剩余 {:.0} 秒", (n - p.bytes) as f64 / p.speed));
        }
    }
    s
}

fn line(ui: &mut Ui<'_>, v: String) {
    ui.text(&v).w_fill().text_sm().truncate().tooltip(&v);
}

fn draw_job(ui: &mut Ui<'_>, job: &mut Job) {
    let p = job.progress();
    let route = job.result.as_ref().map_or(&p.route, |r| &r.route);
    let backend = route.actual.map_or_else(
        || {
            if job.result.is_some() {
                "未执行"
            } else {
                job.plan.backend.label()
            }
        },
        |b| b.label(),
    );
    let reason = route.reason.clone();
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
                    "上传 →"
                } else {
                    "← 下载"
                };
                let ink = if conflict {
                    ui.theme().danger
                } else {
                    ui.theme().accent
                };
                ui.text(dir).text_color(ink).text_sm();
                let name = display(&job.plan.entry.name);
                ui.text(&name).w_fill().truncate().tooltip(&name);
                ui.text(backend).text_sm().tooltip(&reason);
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
                    .button(if job.expanded { "收起" } else { "详情" })
                    .small()
                    .ghost()
                    .clicked()
                {
                    job.expanded = !job.expanded;
                }
                if job.active() {
                    if ui
                        .button("取消")
                        .small()
                        .outline()
                        .disabled(job.cancelling())
                        .clicked()
                    {
                        job.cancel();
                    }
                } else if let Some(r) = &job.result {
                    let switch = r.offer_sftp && r.retryable();
                    let button = if r.needs_review() {
                        Some("核对")
                    } else if r.retryable() {
                        Some(if r.cancelled {
                            "重新传输"
                        } else {
                            "重试"
                        })
                    } else {
                        None
                    };
                    if switch && ui.button("改用 SFTP").small().outline().clicked() {
                        job.switch_to_sftp();
                        ui.request_repaint();
                    } else if let Some(text) = button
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
                    format!("源    {}  ·  {}", path(&c.src), metadata(&c.from)),
                );
                line(
                    ui,
                    format!("目标  {}  ·  {}", path(&c.dst), metadata(&c.to)),
                );
                ui.row().gap(8).items_center().children(|ui| {
                    ui.checkbox(&mut job.apply_all, "本批次同类冲突");
                    if ui.button("跳过").small().outline().clicked() {
                        job.respond(c, Decision::Skip);
                    }
                    if ui.button("保留两者").small().outline().clicked() {
                        job.respond(c, Decision::KeepBoth);
                    }
                    match c.kind {
                        Collision::File => {
                            if ui.button("覆盖文件").small().danger().clicked() {
                                job.respond(c, Decision::Replace);
                            }
                        }
                        Collision::Directory => {
                            if ui.button("合并目录").small().primary().clicked() {
                                job.respond(c, Decision::Merge);
                            }
                        }
                        Collision::Other => {
                            ui.text("类型不同或链接，不能覆盖").muted().text_sm();
                        }
                    }
                });
            }
            if job.expanded {
                let started = job
                    .started
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| timestamp(d.as_secs() as i64))
                    .unwrap_or_else(|| "未开始".into());
                let mut dst = &p.destination;
                if let Some(r) = &job.result {
                    dst = &r.destination;
                }
                if dst.as_os_str().is_empty() {
                    dst = &job.plan.dst;
                }
                line(
                    ui,
                    format!(
                        "{backend} · 批次 {} · 第 {} 次 · {} · {}",
                        job.batch, job.attempts, started, job.plan.host.address
                    ),
                );
                if !reason.is_empty() {
                    line(ui, format!("选择依据    {reason}"));
                }
                if let Some(stats) = job.result.as_ref().and_then(|r| r.stats.as_ref()) {
                    line(
                        ui,
                        format!(
                            "rsync 收发 {} · 新数据 {} · 匹配数据 {}",
                            bytes(stats.wire),
                            bytes(stats.literal),
                            bytes(stats.matched)
                        ),
                    );
                }
                line(ui, format!("源    {}", path(&job.plan.src)));
                line(ui, format!("目标  {}", path(dst)));
            }
            if let Some(r) = &job.result {
                for note in r
                    .notes
                    .iter()
                    .take(if job.expanded { usize::MAX } else { 1 })
                {
                    line(ui, note.clone());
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
        if p.stage == "rsync 传输中" {
            ui.request_repaint_after(std::time::Duration::from_millis(180));
        }
        speed += p.speed;
        conflicts += usize::from(p.conflict.is_some());
    }
    ui.row().w_fill().gap(12).items_center().children(|ui| {
        if ui
            .button(if queue.collapsed {
                "展开任务"
            } else {
                "收起任务"
            })
            .small()
            .outline()
            .clicked()
        {
            queue.collapsed = !queue.collapsed;
        }
        ui.text(format_args!(
            "传输  ·  活动 {count}  ·  冲突 {conflicts}  ·  {}/s",
            bytes(speed as u64)
        ))
        .text_sm();
        ui.spacer();
        if ui.button("清除成功项").small().ghost().clicked() {
            queue.jobs.retain(|j| {
                !j.result
                    .as_ref()
                    .is_some_and(|r| r.notes.is_empty() && !r.retryable() && !r.needs_review())
            });
        }
        if ui
            .button("全部取消")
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
