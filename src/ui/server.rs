use super::{Action, file_table, pane};
use crate::{
    directory::display,
    panel::{Endpoint, Move, Panel, address_for},
    remote::{Event, Failure, Identity, Session, Target},
};
use cpui::{Ui, Waker};
use std::{collections::HashMap, path::PathBuf};
use tokio::{runtime::Handle, sync::mpsc::error::TryRecvError, task::JoinHandle};

#[derive(PartialEq, Eq, Default)]
pub(super) enum Phase {
    #[default]
    Idle,
    Connecting,
    Online,
    Offline(Option<Failure>),
}

struct Navigation {
    path: PathBuf,
    back: Vec<PathBuf>,
    forward: Vec<PathBuf>,
    hidden: bool,
}

#[derive(Default)]
pub(super) struct Server {
    pub target: Target,
    pub phase: Phase,
    pub session: Option<Session>,
    pub resolved: Option<Identity>,
    pub disconnect_requested: bool,
    pub drain: bool,
    generation: u64,
    history: HashMap<Identity, Navigation>,
    retiring: Vec<JoinHandle<()>>,
}

impl Server {
    fn remember(&mut self, p: &Panel) {
        if self.phase == Phase::Online
            && p.listing.as_ref().is_some_and(|l| !l.partial)
            && let Some(id) = &self.resolved
        {
            self.history.insert(
                id.clone(),
                Navigation {
                    path: p.path().to_owned(),
                    back: p.back.clone(),
                    forward: p.forward.clone(),
                    hidden: p.hidden,
                },
            );
        }
    }

    fn retire(&mut self) {
        self.retiring.retain(|task| !task.is_finished());
        if let Some(session) = self.session.take() {
            self.retiring.push(session.task);
        }
    }

    pub fn shutdown(&mut self, runtime: &Handle) {
        self.retire();
        let tasks = std::mem::take(&mut self.retiring);
        if !tasks.is_empty() {
            runtime.block_on(async {
                for task in tasks {
                    let _ = task.await;
                }
            });
        }
    }

    pub fn start(&mut self, p: &mut Panel, runtime: &Handle, wake: Waker) {
        if let Err(reason) = self.target.validate() {
            self.phase = Phase::Offline(Some(reason));
            return;
        }
        self.remember(p);
        self.retire();
        self.generation += 1;
        *p = Panel::at(Endpoint::Disconnected, "/".into());
        self.resolved = None;
        self.phase = Phase::Connecting;
        self.session = Some(Session::start(runtime, self.target.clone(), wake));
    }

    pub fn disconnect(&mut self, p: &mut Panel, reason: Option<Failure>) {
        self.remember(p);
        self.retire();
        p.endpoint = Endpoint::Disconnected;
        p.loading = false;
        p.revert();
        self.phase = Phase::Offline(reason);
        self.disconnect_requested = false;
        self.drain = false;
    }

    pub fn poll(&mut self, p: &mut Panel) {
        while let Some(session) = &mut self.session {
            match session.events.try_recv() {
                Ok(Event::Resolved(id)) => self.resolved = Some(id),
                Ok(Event::Connected(home)) => {
                    self.phase = Phase::Online;
                    *p = Panel::at(Endpoint::Remote(self.generation), home.clone());
                    let mut path = home;
                    if let Some(nav) = self.resolved.as_ref().and_then(|id| self.history.get(id)) {
                        p.back = nav.back.clone();
                        p.forward = nav.forward.clone();
                        p.hidden = nav.hidden;
                        path = nav.path.clone();
                    }
                    p.address = address_for(&path);
                    session.load(p.begin(path, Move::Refresh, p.hidden));
                }
                Ok(Event::Listed(req, result)) => p.complete(req, result),
                Ok(Event::Closed(reason)) => self.disconnect(p, Some(reason)),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => self.disconnect(p, Some(Failure::Disconnected)),
            }
        }
    }

    pub fn status(&self, p: &Panel) -> String {
        let host = self
            .resolved
            .as_ref()
            .map(|id| id.address.as_str())
            .unwrap_or(&self.target.host);
        match self.phase {
            Phase::Idle => "输入 SSH 别名或 用户@主机，使用已有密钥或 SSH Agent 登录".into(),
            Phase::Connecting => format!("正在连接 {host}…"),
            Phase::Online if p.listing.is_none() => format!("SFTP  ·  {host}  ·  尚未加载目录"),
            Phase::Online => format!("SFTP  ·  {host}  ·  {}", display(p.path().as_os_str())),
            Phase::Offline(_) => "已断开 · 重新连接后会重新读取目录".into(),
        }
    }

    pub fn draw(
        &mut self,
        ui: &mut Ui<'_>,
        p: &mut Panel,
        active: bool,
        focus: bool,
        width: f32,
        runtime: &Handle,
    ) -> Action {
        let mut action = Action::default();
        let mut stop = false;
        let mut start = false;
        ui.column().fill().gap(8).children(|ui| {
            let address = self
                .resolved
                .as_ref()
                .map(|id| id.address.as_str())
                .unwrap_or(&self.target.host);
            match self.phase {
                Phase::Online | Phase::Connecting => {
                    let online = self.phase == Phase::Online;
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        let ink = if online {
                            ui.theme().success
                        } else {
                            ui.theme().accent
                        };
                        ui.text(if online { "已连接" } else { "连接中" })
                            .text_color(ink);
                        ui.text(address).w_fill().truncate().tooltip(address);
                        stop = ui
                            .button(if online { "断开" } else { "取消" })
                            .small()
                            .outline()
                            .clicked();
                    });
                    if online {
                        action = pane(ui, p, 1, active, focus, width);
                    } else {
                        ui.text("正在验证 SSH 主机并打开 SFTP…").muted();
                    }
                }
                Phase::Idle | Phase::Offline(_) => {
                    let offline = self.phase != Phase::Idle;
                    ui.row().w_fill().gap(6).items_center().children(|ui| {
                        ui.heading(if offline {
                            "服务器 · 已断开"
                        } else {
                            "连接服务器"
                        });
                    });
                    ui.row().w_fill().gap(5).children(|ui| {
                        let host = ui
                            .text_input(&mut self.target.host)
                            .w_fill()
                            .placeholder("SSH 别名或 用户@主机")
                            .response();
                        let port = ui
                            .text_input(&mut self.target.port)
                            .w(62)
                            .placeholder("端口")
                            .response();
                        let button = ui
                            .button(if offline { "重连" } else { "连接" })
                            .primary()
                            .clicked();
                        start = (host.submitted() || port.submitted() || button)
                            && ui.input().preedit.is_empty();
                    });
                    if let Phase::Offline(Some(reason)) = self.phase {
                        if let Some(id) = &self.resolved {
                            ui.text(&id.address)
                                .w_fill()
                                .truncate()
                                .tooltip(&id.address);
                        }
                        let danger = ui.theme().danger;
                        ui.text(reason.message())
                            .w_fill()
                            .text_color(danger)
                            .tooltip(reason.message());
                    }
                    if p.listing.is_some() {
                        let path = display(p.path().as_os_str());
                        ui.text(format_args!("上次列表 · {path}"))
                            .w_fill()
                            .truncate()
                            .tooltip(&path)
                            .muted();
                        ui.column().fill().disabled(true).children(|ui| {
                            file_table(ui, p, width);
                        });
                    } else {
                        ui.text("端口留空时使用 SSH 配置。").muted();
                        ui.text("仅支持公钥或 SSH Agent 认证。").muted();
                    }
                }
            }
        });
        if stop && self.phase == Phase::Online {
            self.disconnect_requested = true;
        } else if stop {
            self.disconnect(p, None);
        }
        if start {
            self.start(p, runtime, ui.waker());
        }
        action
    }
}
