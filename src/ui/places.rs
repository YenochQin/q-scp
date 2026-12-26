use super::{Browser, Panel};
use crate::{
    directory::display,
    state::{Loaded, Navigation, Record, Settings, Store},
};
use cpui::{IconName, Ui};
use std::{io, path::PathBuf};

#[derive(Default)]
pub(super) struct Persistence {
    pub store: Option<Store>,
    pub local: Option<Navigation>,
    pub records: Vec<(String, Record)>,
    pub warning: Option<String>,
}

impl Persistence {
    pub fn warning(&self) -> Option<&str> {
        if self.store.as_ref().is_some_and(Store::failed) {
            Some("状态文件损坏或写入失败，请检查用户状态目录")
        } else {
            self.warning.as_deref()
        }
    }
}

impl Browser {
    pub fn with_state(mut self, loaded: io::Result<Loaded>) -> Self {
        match loaded {
            Ok(Loaded {
                store,
                settings,
                interrupted,
            }) => {
                self.split = settings.split;
                self.queue.backend = settings.backend;
                self.state.local = settings.local;
                self.state.records = interrupted;
                if let Some(server) = &mut self.server {
                    server.history = settings.hosts.into_iter().collect();
                    if let Some(target) = settings.last.filter(|t| t.validate().is_ok()) {
                        server.last = Some(target.clone());
                        server.current.target = target;
                    }
                }
                self.queue.writer = Some(store.writer.clone());
                self.state.store = Some(store);
            }
            Err(e) => self.state.warning = Some(format!("本次不保存导航或恢复记录 · {e}")),
        }
        self
    }

    pub(super) fn save_state(&mut self) {
        let (Some(store), Some(server)) = (&self.state.store, &mut self.server) else {
            return;
        };
        if let Some(nav) = Navigation::capture(&self.panels[0]) {
            self.state.local = Some(nav);
        }
        server.remember(&self.panels[1]);
        store.save(Settings {
            backend: self.queue.backend,
            local: self.state.local.clone(),
            hosts: server
                .history
                .iter()
                .map(|(id, nav)| (id.clone(), nav.clone()))
                .collect(),
            last: server.last.clone(),
            split: self.split,
        });
    }
}

pub(super) fn favorites(ui: &mut Ui<'_>, p: &mut Panel, width: f32) -> Option<PathBuf> {
    let mut visit = None;
    let favorite = p.favorites.iter().position(|path| path == p.path());
    let icon = if favorite.is_some() {
        IconName::Star
    } else {
        IconName::Bookmark
    };
    let trigger = ui
        .button(if width >= 370. { "收藏" } else { "" })
        .icon(icon)
        .tooltip("收藏与历史")
        .small()
        .outline()
        .response();
    ui.popover(&trigger).w(296).children(|ui| {
        if ui
            .button(if favorite.is_some() {
                "取消当前收藏"
            } else {
                "收藏当前目录"
            })
            .w_fill()
            .disabled(!p.ready())
            .clicked()
        {
            match favorite {
                Some(i) => {
                    p.favorites.remove(i);
                }
                None => p.favorites.push(p.path().to_owned()),
            }
            p.changed = true;
            ui.close_popover();
        }
        if !p.favorites.is_empty() {
            let h = (p.favorites.len() as f32 * 36.).min(210.);
            ui.scroll().w_fill().h(h).gap(3).children(|ui| {
                let mut remove = None;
                for (i, path) in p.favorites.iter().enumerate() {
                    ui.row().w_fill().gap(3).children(|ui| {
                        let label = display(path.as_os_str());
                        if ui
                            .button(&label)
                            .ghost()
                            .w_fill()
                            .tooltip(&label)
                            .disabled(p.loading)
                            .clicked()
                        {
                            visit = Some(path.clone());
                            ui.close_popover();
                        }
                        if ui.button("×").small().ghost().tooltip("移除收藏").clicked() {
                            remove = Some(i);
                        }
                    });
                }
                if let Some(i) = remove {
                    p.favorites.remove(i);
                    p.changed = true;
                }
            });
        }
        if ui
            .button("清除本栏前进和后退历史")
            .small()
            .w_fill()
            .ghost()
            .disabled(p.loading)
            .clicked()
        {
            p.back.clear();
            p.forward.clear();
            p.changed = true;
            ui.close_popover();
        }
    });
    visit
}

pub(super) fn recovery(
    ui: &mut Ui<'_>,
    state: &mut Persistence,
    queue: &mut crate::transfer::Queue,
    server: Option<&super::Server>,
    right: &Panel,
) {
    let trigger = ui
        .button(format_args!("中断任务 · {}", state.records.len()))
        .small()
        .primary()
        .response();
    let mut remove = None;
    let max_height = (ui.window_size().1 - 170.).clamp(140., 390.);
    let height = state
        .records
        .iter()
        .take(4)
        .map(|(_, r)| if r.current.is_some() { 172. } else { 127. })
        .sum::<f32>()
        .min(max_height);
    ui.popover(&trigger).w(530).children(|ui| {
        ui.heading("中断的传输");
        ui.text("请连接原服务器。rsync 中断后先核对，重传会保留原临时项。")
            .text_sm();
        ui.scroll().w_fill().h(height).gap(8).children(|ui| {
            for (i, (_, record)) in state.records.iter().enumerate() {
                let plan = &record.plan;
                let host = server
                    .filter(|s| {
                        s.current.phase == super::Phase::Online
                            && !s.current.disconnect_requested
                            && !s.current.drain
                    })
                    .and_then(|s| s.current.resolved.as_ref())
                    .filter(|h| record.matches(h, &right.home));
                ui.column()
                    .w_fill()
                    .p(8)
                    .gap(4)
                    .rounded_md()
                    .bordered()
                    .children(|ui| {
                        let dir = if plan.upload { "上传" } else { "下载" };
                        ui.text(format_args!(
                            "{dir} · {} · {} · 已提交 {} 项",
                            plan.host.target.host, plan.host.address, record.completed
                        ));
                        let mut line = |label: &str, p: &std::path::Path| {
                            let text = format!("{label}  {}", display(p.as_os_str()));
                            ui.text(&text).truncate().text_sm().w_fill().tooltip(&text);
                        };
                        line("源", &plan.src);
                        line("目标", &plan.dst);
                        if let Some(c) = &record.current {
                            line("最后记录的临时项", &c.temporary);
                            ui.text(format_args!(
                                "最后记录的文件已确认 {} B，不续写",
                                c.confirmed
                            ))
                            .muted()
                            .text_sm();
                        }
                        ui.row().gap(6).children(|ui| {
                            if ui
                                .button(
                                    if record.current.as_ref().is_some_and(|c| {
                                        c.backend == crate::transfer::Backend::Rsync
                                    }) {
                                        "核对 rsync"
                                    } else {
                                        "从头重传"
                                    },
                                )
                                .primary()
                                .small()
                                .disabled(host.is_none())
                                .clicked()
                                && let Some(id) = host
                                && queue.recover(record, id, &right.home)
                            {
                                remove = Some(i);
                                ui.close_popover();
                                ui.request_repaint();
                            }
                            if ui.button("仅移除记录").outline().small().clicked() {
                                remove = Some(i);
                            }
                        });
                    });
            }
        });
    });
    if let Some(i) = remove
        && let Some(store) = &state.store
    {
        let (id, _) = state.records.remove(i);
        store.writer.forget(id);
    }
}
