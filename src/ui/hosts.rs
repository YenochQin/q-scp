//! The server home, opt-in alias import and per-user preferences.
use super::server::{Phase, Tab};
use crate::{
    language::Language,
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
        language: Language,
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
            self.error = tr!(
                "未找到用户配置目录",
                "User configuration directory not found"
            )
            .into();
            return;
        };
        match profiles::startup(&dir) {
            Ok(prefs) => {
                self.dir = Some(dir);
                prefs.language.activate();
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
            language: self.prefs.language,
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
            self.error = tr!(
                "无法写入用户配置，请检查 servers.json",
                "Cannot save settings. Check servers.json."
            )
            .into();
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
            Err(_) => Err(Error::other(tr!(
                "配置操作未完成，请重试",
                "Settings operation interrupted. Retry."
            ))),
        };
        self.pending = None;
        match result {
            Ok(Update::Saved(next)) => {
                let font_changed = next.font_family != self.prefs.font_family;
                next.language.activate();
                self.prefs = next;
                self.filter.clear();
                self.home();
                self.message = if font_changed {
                    tr!(
                        "已保存，重启后应用新字体",
                        "Saved. Restart to apply the new font."
                    )
                } else {
                    tr!("已保存", "Saved")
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
                self.message = trf!(
                    "可导入 {} 个别名 · 已跳过已保存项和通配规则",
                    "{} aliases available · saved entries and wildcard rules excluded",
                    items.len()
                );
                if found.skipped > 0 {
                    self.message.push_str(&trf!(
                        " · {} 个 Include 未读取",
                        " · {} unread includes",
                        found.skipped
                    ));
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
            ui.text(tr!("正在处理配置…", "Updating settings…")).muted();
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
                        .button(tr!("新增", "Add"))
                        .icon(IconName::Plus)
                        .small()
                        .outline()
                        .tooltip(tr!("新建服务器配置", "Add a server"))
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
                        .button(tr!("导入 SSH", "Import SSH"))
                        .icon(IconName::Download)
                        .small()
                        .outline()
                        .tooltip(tr!(
                            "从 ~/.ssh/config 选择别名",
                            "Select aliases from ~/.ssh/config"
                        ))
                        .clicked();
                    if width > 400. {
                        ui.text_input(&mut self.filter)
                            .small()
                            .icon(IconName::Search)
                            .w_fill()
                            .placeholder(tr!("搜索服务器或分组", "Search servers or groups"))
                            .clearable();
                    }
                });
                if width <= 400. && !self.prefs.servers.is_empty() {
                    ui.text_input(&mut self.filter)
                        .small()
                        .icon(IconName::Search)
                        .w_fill()
                        .placeholder(tr!("搜索服务器或分组", "Search servers or groups"))
                        .clearable();
                }
                if let Some(target) = last {
                    ui.row().gap(7).items_center().children(|ui| {
                        ui.text(tr!("最近", "Recent")).text_sm().muted();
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
                            ui.heading(tr!("保存常用服务器", "Save your servers"));
                            ui.text(tr!(
                                "可直接连接，或从 SSH 配置中选择别名。",
                                "Connect directly or import aliases from your SSH config."
                            ))
                            .text_sm()
                            .muted();
                            if ui
                                .button(tr!("设置语言、默认目录与字体", "Settings"))
                                .small()
                                .outline()
                                .clicked()
                            {
                                go = Some(Page::Defaults {
                                    language: self.prefs.language,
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
                    ui.text(trf!("服务器  ·  {}", "Servers  ·  {}", filtered.len()))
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
                    tr!("编辑服务器", "Edit server")
                } else {
                    tr!("新增服务器", "Add server")
                });
                ui.scroll().w_fill().h_fill().gap(8).children(|ui| {
                    field(
                        ui,
                        tr!("显示名称", "Display name"),
                        &mut draft.name,
                        tr!("留空使用 SSH 地址", "Leave blank to use the SSH address"),
                    );
                    field(
                        ui,
                        tr!("SSH 别名或 用户@主机", "SSH alias or user@host"),
                        &mut draft.target.host,
                        tr!("服务器地址", "Server address"),
                    );
                    ui.row().w_fill().gap(8).children(|ui| {
                        ui.column().w(110).gap(4).children(|ui| {
                            field(
                                ui,
                                tr!("端口", "Port"),
                                &mut draft.target.port,
                                tr!("SSH 配置", "SSH config"),
                            )
                        });
                        ui.column().w_fill().gap(4).children(|ui| {
                            field(
                                ui,
                                tr!("分组", "Group"),
                                &mut draft.group,
                                tr!("可选", "Optional"),
                            )
                        });
                    });
                    field(
                        ui,
                        tr!("连接后打开", "Open on connection"),
                        &mut draft.start,
                        tr!(
                            "继承远端默认目录，例如 /data",
                            "Use remote default, e.g. /data"
                        ),
                    );
                    ui.text(tr!(
                        "~ 表示登录目录。保存不会中断现有连接。",
                        "~ opens the login directory. Saving keeps connections open."
                    ))
                    .text_sm()
                    .muted();
                });
                ui.row().w_fill().gap(6).children(|ui| {
                    if ui.button(tr!("保存", "Save")).primary().clicked() {
                        let mut next = self.prefs.clone();
                        if let Some(i) = index {
                            next.servers[*i] = draft.clone();
                        } else {
                            next.servers.push(draft.clone());
                        }
                        save = Some(next);
                    }
                    if ui.button(tr!("返回", "Back")).outline().clicked() {
                        go = Some(Page::List);
                    }
                    ui.spacer();
                    if let Some(i) = index
                        && ui
                            .button(if *remove {
                                tr!("确认移除", "Confirm removal")
                            } else {
                                tr!("移除", "Remove")
                            })
                            .danger()
                            .small()
                            .tooltip(tr!("仅移除 q-scp 配置", "Remove only from q-scp"))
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
                language,
                local,
                remote,
                font,
            } => {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text("语言 / Language");
                    ui.spacer();
                    ui.segmented(language).small().children(|group| {
                        group.item(Language::Chinese, "简体中文");
                        group.item(Language::English, "English");
                    });
                });
                ui.scroll().w_fill().h_fill().gap(9).children(|ui| {
                    field(ui, tr!("本机启动目录", "Local starting directory"), local, tr!("留空恢复上次目录", "Leave blank to restore the last directory"));
                    field(ui, tr!("远端默认目录", "Default remote directory"), remote, tr!("例如 /data", "e.g. /data"));
                    ui.text(tr!("单台服务器的设置优先。两处都留空时恢复上次目录。", "Per-server paths take priority. Leave both blank to restore the last directory."))
                        .text_sm()
                        .muted()
                        .w_fill();
                    ui.text(tr!("可用绝对路径或 ~/子目录，~ 表示主目录。", "Use an absolute path, ~/folder or ~ for home."))
                        .text_sm()
                        .muted()
                        .w_fill();
                    ui.separator();
                    field(
                        ui,
                        tr!("界面字体（重启生效）", "Interface font (restart required)"),
                        font,
                        &crate::platform::desktop::fonts().join(" / "),
                    );
                    ui.text(tr!("输入已安装的字体族名，留空恢复默认非衬线字体。", "Enter an installed font family or leave blank for the default."))
                        .w_fill()
                        .text_sm()
                        .muted();
                });
                ui.row().gap(7).children(|ui| {
                    if ui.button(tr!("保存 / Save", "Save")).primary().clicked() {
                        save = Some(Preferences {
                            language: *language,
                            local_start: local.clone(),
                            remote_start: remote.clone(),
                            font_family: font.trim().to_owned(),
                            servers: self.prefs.servers.clone(),
                        });
                    }
                    if ui.button(tr!("返回", "Back")).outline().clicked() {
                        go = Some(Page::List);
                    }
                });
            }
            Page::Import(items) => {
                ui.heading(tr!("导入 SSH 别名", "Import SSH aliases"));
                ui.text(tr!(
                    "只保存选中的别名。主机、用户、端口和密钥仍由 OpenSSH 解析。",
                    "Only aliases are saved. OpenSSH resolves hosts, users, ports and keys."
                ))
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
                        .button(trf!("导入 {n} 项", "Import ({n})"))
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
                    if ui.button(tr!("返回", "Back")).outline().clicked() {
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
                self.error = tr!("找不到本机 .ssh 目录", "Local .ssh directory not found").into();
                return None;
            };
            self.background(runtime, ui.waker(), move || {
                profiles::aliases(&dir).map(Update::Aliases).map_err(|e| {
                    Error::other(trf!(
                        "读取 ~/.ssh/config 失败 · {e}",
                        "Cannot read ~/.ssh/config · {e}"
                    ))
                })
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
                    .tooltip(tr!("编辑服务器", "Edit server"))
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
                Some(Phase::Online) => tr!("切回已连接页面", "Switch to connected tab"),
                Some(Phase::Connecting) => tr!("连接中", "Connecting"),
                Some(_) => tr!("重新连接", "Reconnect"),
                None if default.is_empty() => tr!("连接服务器", "Connect to server"),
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
