//! The server home, opt-in alias import and per-user preferences.
use super::server::{Phase, Tab};
use crate::{
    profiles::{self, Preferences, Profile},
    remote::Target,
};
use cpui::{IconName, Ui, Waker};
use std::{
    io::{self, Error},
    path::PathBuf,
    sync::mpsc,
};
use tokio::runtime::Handle;

#[derive(Default)]
enum Page {
    #[default]
    List,
    Edit {
        index: Option<usize>,
        draft: Profile,
        remove: bool,
    },
    Defaults {
        local: String,
        remote: String,
        font: String,
    },
    Import(Vec<(String, bool)>),
}

enum Update {
    Saved(Preferences),
    Aliases(profiles::Aliases),
}
#[derive(Default)]
pub(super) struct Hosts {
    pub prefs: Preferences,
    dir: Option<PathBuf>,
    pub ssh_dir: Option<PathBuf>,
    pending: Option<mpsc::Receiver<io::Result<Update>>>,
    page: Page,
    filter: String,
    message: String,
    error: String,
}

impl Hosts {
    pub fn load(&mut self, dir: Option<PathBuf>) {
        self.ssh_dir = crate::platform::ssh_dir();
        let Some(dir) = dir else {
            self.error = "未找到用户配置目录".into();
            return;
        };
        match profiles::startup(&dir) {
            Ok(prefs) => {
                self.dir = Some(dir);
                self.prefs = prefs;
            }
            Err(err) => {
                self.error = err.to_string();
            }
        }
    }
    pub fn list_visible(&self) -> bool {
        matches!(self.page, Page::List)
    }
    pub fn home(&mut self) {
        self.page = Page::List;
        self.message.clear();
        if self.dir.is_some() {
            self.error.clear();
        }
    }
    pub fn settings(&mut self) {
        self.home();
        self.page = Page::Defaults {
            local: self.prefs.local_start.clone(),
            remote: self.prefs.remote_start.clone(),
            font: self.prefs.font_family.clone(),
        };
    }
    fn background(
        &mut self,
        runtime: &Handle,
        wake: Waker,
        work: impl FnOnce() -> io::Result<Update> + Send + 'static,
    ) {
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        self.error.clear();
        runtime.spawn_blocking(move || {
            let _ = tx.send(work());
            wake.wake();
        });
    }
    fn save(&mut self, runtime: &Handle, wake: Waker, next: Preferences) {
        if let Err(e) = next.validate() {
            self.error = e.to_string();
            return;
        }
        let Some(dir) = self.dir.clone() else {
            self.error = "无法写入用户配置，请检查 servers.json".into();
            return;
        };
        let previous = self.prefs.clone();
        self.background(runtime, wake, move || {
            profiles::save(&dir, &previous, &next)?;
            Ok(Update::Saved(next))
        });
    }

    pub fn poll(&mut self) {
        let Some(rx) = &self.pending else {
            return;
        };
        let result = match rx.try_recv() {
            Ok(value) => value,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(_) => Err(Error::other("配置操作未完成，请重试")),
        };
        self.pending = None;
        match result {
            Ok(Update::Saved(next)) => {
                let font_changed = next.font_family != self.prefs.font_family;
                self.prefs = next;
                self.filter.clear();
                self.home();
                self.message = if font_changed {
                    "已保存，重启后应用新字体"
                } else {
                    "已保存"
                }
                .into();
            }
            Ok(Update::Aliases(found)) => {
                let items: Vec<_> = found
                    .names
                    .into_iter()
                    .filter(|name| {
                        !self.prefs.servers.iter().any(|p| {
                            p.target.host.eq_ignore_ascii_case(name) && p.target.port.is_empty()
                        })
                    })
                    .map(|name| (name, false))
                    .collect();
                self.message = format!("可导入 {} 个别名 · 已跳过已保存项和通配规则", items.len());
                if found.skipped > 0 {
                    self.message
                        .push_str(&format!(" · {} 个 Include 未读取", found.skipped));
                }
                self.page = Page::Import(items);
            }
            Err(e) => self.error = e.to_string(),
        }
    }

    pub fn draw(
        &mut self,
        ui: &mut Ui<'_>,
        runtime: &Handle,
        width: f32,
        quick: &Target,
        others: &[Tab],
        last: &Option<Target>,
    ) -> Option<Target> {
        if self.pending.is_some() {
            ui.text("正在处理配置…").muted();
            return None;
        }
        if !self.error.is_empty() {
            let ink = ui.theme().danger;
            ui.text(&self.error)
                .w_fill()
                .text_sm()
                .text_color(ink)
                .tooltip(&self.error);
        } else if !self.message.is_empty() {
            ui.text(&self.message).w_fill().text_sm().muted();
        }
        let mut connect = None;
        let mut go = None;
        let mut save = None;
        let mut import = false;
        match &mut self.page {
            Page::List => {
                ui.row().w_fill().gap(6).items_center().children(|ui| {
                    if ui
                        .button("新增")
                        .icon(IconName::Plus)
                        .small()
                        .outline()
                        .tooltip("新建服务器配置")
                        .clicked()
                    {
                        let mut draft = Profile::default();
                        if self.prefs.find(quick).is_none() {
                            draft.target = quick.clone();
                        }
                        go = Some(Page::Edit {
                            index: None,
                            draft,
                            remove: false,
                        });
                    }
                    import = ui
                        .button("导入 SSH")
                        .icon(IconName::Download)
                        .small()
                        .outline()
                        .tooltip("从 ~/.ssh/config 选择别名")
                        .clicked();
                    if width > 400. {
                        ui.text_input(&mut self.filter)
                            .small()
                            .icon(IconName::Search)
                            .w_fill()
                            .placeholder("搜索服务器或分组")
                            .clearable();
                    }
                });
                if width <= 400. && !self.prefs.servers.is_empty() {
                    ui.text_input(&mut self.filter)
                        .small()
                        .icon(IconName::Search)
                        .w_fill()
                        .placeholder("搜索服务器或分组")
                        .clearable();
                }
                if let Some(target) = last {
                    ui.row().gap(7).items_center().children(|ui| {
                        ui.text("最近").text_sm().muted();
                        if ui
                            .button(&target.host)
                            .small()
                            .icon(IconName::FolderOpen)
                            .outline()
                            .clicked()
                        {
                            connect = Some(target.clone());
                        }
                    });
                }
                ui.separator();
                if self.prefs.servers.is_empty() {
                    ui.column()
                        .fill()
                        .gap(10)
                        .p(12)
                        .items_center()
                        .justify_center()
                        .children(|ui| {
                            let ink = ui.theme().accent;
                            ui.icon(IconName::Server).size(30).text_color(ink);
                            ui.heading("保存常用服务器");
                            ui.text("可直接连接，或从 SSH 配置中选择别名。")
                                .text_sm()
                                .muted();
                            if ui.button("设置默认目录与字体").small().outline().clicked()
                            {
                                go = Some(Page::Defaults {
                                    local: self.prefs.local_start.clone(),
                                    remote: self.prefs.remote_start.clone(),
                                    font: self.prefs.font_family.clone(),
                                });
                            }
                        });
                } else {
                    let query = self.filter.trim().to_lowercase();
                    let mut filtered: Vec<_> = self
                        .prefs
                        .servers
                        .iter()
                        .enumerate()
                        .filter(|(_, p)| {
                            [p.title(), &p.target.host, &p.group]
                                .iter()
                                .any(|v| v.to_lowercase().contains(&query))
                        })
                        .collect();
                    filtered.sort_by_key(|(_, p)| (&p.group, p.title()));
                    ui.text(format_args!("服务器  ·  {}", filtered.len()))
                        .text_sm()
                        .muted();
                    let columns = if width < 400. { 1 } else { 2 };
                    let card_width = (width - 22.) / columns as f32;
                    ui.scroll().w_fill().h_fill().gap(8).children(|ui| {
                        for row in filtered.chunks(columns) {
                            ui.row().w_fill().gap(8).children(|ui| {
                                for &(i, profile) in row {
                                    let status = others
                                        .iter()
                                        .find(|t| t.connection.target == profile.target)
                                        .map(|t| &t.connection.phase);
                                    ui.key(i, |ui| {
                                        let (open, edit) =
                                            card(ui, profile, status, card_width, &self.prefs);
                                        if open {
                                            connect = Some(profile.target.clone());
                                        }
                                        if edit {
                                            go = Some(Page::Edit {
                                                index: Some(i),
                                                draft: profile.clone(),
                                                remove: false,
                                            });
                                        }
                                    });
                                }
                            });
                        }
                    });
                }
            }
            Page::Edit {
                index,
                draft,
                remove,
            } => {
                ui.heading(if index.is_some() {
                    "编辑服务器"
                } else {
                    "新增服务器"
                });
                ui.scroll().w_fill().h_fill().gap(8).children(|ui| {
                    field(ui, "显示名称", &mut draft.name, "留空使用 SSH 地址");
                    field(
                        ui,
                        "SSH 别名或 用户@主机",
                        &mut draft.target.host,
                        "服务器地址",
                    );
                    ui.row().w_fill().gap(8).children(|ui| {
                        ui.column()
                            .w(110)
                            .gap(4)
                            .children(|ui| field(ui, "端口", &mut draft.target.port, "SSH 配置"));
                        ui.column()
                            .w_fill()
                            .gap(4)
                            .children(|ui| field(ui, "分组", &mut draft.group, "可选"));
                    });
                    field(
                        ui,
                        "连接后打开",
                        &mut draft.start,
                        "继承远端默认目录，例如 /data",
                    );
                    ui.text("~ 表示登录目录。保存不会中断现有连接。")
                        .text_sm()
                        .muted();
                });
                ui.row().w_fill().gap(6).children(|ui| {
                    if ui.button("保存").primary().clicked() {
                        let mut next = self.prefs.clone();
                        if let Some(i) = index {
                            next.servers[*i] = draft.clone();
                        } else {
                            next.servers.push(draft.clone());
                        }
                        save = Some(next);
                    }
                    if ui.button("返回").outline().clicked() {
                        go = Some(Page::List);
                    }
                    ui.spacer();
                    if let Some(i) = index
                        && ui
                            .button(if *remove { "确认移除" } else { "移除" })
                            .danger()
                            .small()
                            .tooltip("仅移除 q-scp 配置")
                            .clicked()
                    {
                        if *remove {
                            let mut next = self.prefs.clone();
                            next.servers.remove(*i);
                            save = Some(next);
                        } else {
                            *remove = true;
                        }
                    }
                });
            }
            Page::Defaults {
                local,
                remote,
                font,
            } => {
                ui.heading("默认目录与字体");
                ui.scroll().w_fill().h_fill().gap(9).children(|ui| {
                    field(ui, "本机启动目录", local, "留空恢复上次目录");
                    field(ui, "远端默认目录", remote, "例如 /data");
                    ui.text("单台服务器的设置优先。两处都留空时恢复上次目录。")
                        .text_sm()
                        .muted()
                        .w_fill();
                    ui.text("可用绝对路径或 ~/子目录，~ 表示主目录。")
                        .text_sm()
                        .muted()
                        .w_fill();
                    ui.separator();
                    field(
                        ui,
                        "界面字体（重启生效）",
                        font,
                        &crate::platform::desktop::fonts().join(" / "),
                    );
                    ui.text("输入已安装的字体族名，留空恢复默认非衬线字体。")
                        .w_fill()
                        .text_sm()
                        .muted();
                });
                ui.row().gap(7).children(|ui| {
                    if ui.button("保存").primary().clicked() {
                        save = Some(Preferences {
                            local_start: local.clone(),
                            remote_start: remote.clone(),
                            font_family: font.trim().to_owned(),
                            servers: self.prefs.servers.clone(),
                        });
                    }
                    if ui.button("返回").outline().clicked() {
                        go = Some(Page::List);
                    }
                });
            }
            Page::Import(items) => {
                ui.heading("导入 SSH 别名");
                ui.text("只保存选中的别名。主机、用户、端口和密钥仍由 OpenSSH 解析。")
                    .w_fill()
                    .text_sm()
                    .muted();
                ui.scroll().w_fill().h_fill().gap(4).children(|ui| {
                    for (alias, selected) in items.iter_mut() {
                        ui.checkbox(selected, &*alias);
                    }
                });
                ui.row().gap(6).children(|ui| {
                    let n = items.iter().filter(|(_, s)| *s).count();
                    if ui
                        .button(format_args!("导入 {n} 项"))
                        .primary()
                        .disabled(n == 0)
                        .clicked()
                    {
                        let mut next = self.prefs.clone();
                        for (alias, _) in items.iter().filter(|(_, selected)| *selected) {
                            next.servers.push(Profile {
                                target: Target {
                                    host: alias.clone(),
                                    ..Default::default()
                                },
                                ..Default::default()
                            });
                        }
                        save = Some(next);
                    }
                    if ui.button("返回").outline().clicked() {
                        go = Some(Page::List);
                    }
                });
            }
        }
        if let Some(page) = go {
            self.home();
            self.page = page;
        }
        if let Some(next) = save {
            self.save(runtime, ui.waker(), next);
        }
        if import {
            let Some(dir) = self.ssh_dir.clone() else {
                self.error = "找不到本机 .ssh 目录".into();
                return None;
            };
            self.background(runtime, ui.waker(), move || {
                profiles::aliases(&dir)
                    .map(Update::Aliases)
                    .map_err(|e| Error::other(format!("读取 ~/.ssh/config 失败 · {e}")))
            });
        }
        connect
    }
}

fn field(ui: &mut Ui<'_>, label: &str, value: &mut String, placeholder: &str) {
    ui.text(label).text_sm().muted();
    ui.text_input(value).w_fill().placeholder(placeholder);
}

fn card(
    ui: &mut Ui<'_>,
    profile: &Profile,
    status: Option<&Phase>,
    width: f32,
    prefs: &Preferences,
) -> (bool, bool) {
    let mut edit = false;
    let ink = ui.theme().accent;
    let surface = ui.theme().background.mix(ink, 0.05);
    let (_, hit) = ui
        .column()
        .w(width)
        .p(11)
        .gap(6)
        .rounded_lg()
        .bordered()
        .bg(surface)
        .hover(|s| s.bg(surface.mix(ink, 0.1)))
        .children_with_response(|ui| {
            ui.row().w_fill().gap(5).items_center().children(|ui| {
                ui.avatar(profile.title())
                    .size(27)
                    .bg(surface.mix(ink, 0.17))
                    .text_color(ink);
                ui.text(profile.title())
                    .w_fill()
                    .truncate()
                    .tooltip(profile.title());
                edit = ui
                    .button("")
                    .icon(IconName::Edit)
                    .icon_only()
                    .small()
                    .ghost()
                    .tooltip("编辑服务器")
                    .clicked();
            });
            let mut label = if profile.title() == profile.target.host {
                "SSH".to_owned()
            } else {
                profile.target.host.clone()
            };
            if !profile.target.port.is_empty() {
                label.push_str(&format!(" · {}", profile.target.port));
            }
            if !profile.group.is_empty() {
                label.push_str(&format!(" · {}", profile.group));
            }
            ui.text(&label)
                .text_sm()
                .muted()
                .w_fill()
                .truncate()
                .tooltip(&label);
            let default = prefs.remote_path(&profile.target);
            let text = match status {
                Some(Phase::Online) => "切回已连接页面",
                Some(Phase::Connecting) => "连接中",
                Some(_) => "重新连接",
                None if default.is_empty() => "连接服务器",
                None => default,
            };
            ui.row().w_fill().gap(6).items_center().children(|ui| {
                ui.icon(IconName::FolderOpen).size(14).text_color(ink);
                ui.text(text)
                    .text_sm()
                    .text_color(ink)
                    .w_fill()
                    .truncate()
                    .tooltip(text);
            });
        });
    (hit.clicked() && !edit, edit)
}
