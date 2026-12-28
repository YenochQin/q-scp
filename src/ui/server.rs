//! The visible connection owns panels[1]. A background tab owns its own panel
//! and channels, so returning home never tears down a live SSH session.
use super::{Action, PaneInput, file_table, hosts::Hosts, pane};
use crate::{
    directory::display,
    panel::{Endpoint, Move, Panel, address_for},
    profiles::Preferences,
    remote::{Event, Failure, Identity, Session, Target},
    state::Navigation,
    transfer::Queue,
};
use cpui::{IconName, Ui, Waker};
use std::{collections::HashMap, mem, path::PathBuf};
use tokio::{runtime::Handle, sync::mpsc::error::TryRecvError, task::JoinHandle};

#[derive(PartialEq, Eq, Default)]
pub(super) enum Phase {
    #[default]
    Idle,
    Connecting,
    Online,
    Offline(Option<Failure>),
}

#[derive(Default)]
pub(super) struct Connection {
    pub target: Target,
    pub phase: Phase,
    pub session: Option<Session>,
    pub resolved: Option<Identity>,
    pub disconnect_requested: bool,
    pub closing_tab: bool,
    pub drain: bool,
    id: u64,
    refresh: Option<PathBuf>,
}
pub(super) struct Tab {
    pub connection: Connection,
    panel: Panel,
}

#[derive(Default)]
pub(super) struct Server {
    pub current: Connection,
    parked: Vec<Tab>,
    generation: u64,
    pub focus_on_switch: bool,
    pub hosts: Hosts,
    pub history: HashMap<Identity, Navigation>,
    pub last: Option<Target>,
    retiring: Vec<JoinHandle<()>>,
}

fn disconnected() -> Panel {
    Panel::at(Endpoint::Disconnected, "/".into())
}

impl Connection {
    fn remember(&self, p: &Panel, history: &mut HashMap<Identity, Navigation>) {
        if self.phase == Phase::Online
            && let Some(id) = &self.resolved
            && let Some(nav) = Navigation::capture(p)
        {
            history.insert(id.clone(), nav);
        }
    }

    fn retire(&mut self, tasks: &mut Vec<JoinHandle<()>>) {
        if let Some(session) = self.session.take() {
            tasks.push(session.task);
        }
    }

    fn disconnect(
        &mut self,
        p: &mut Panel,
        reason: Option<Failure>,
        tasks: &mut Vec<JoinHandle<()>>,
    ) {
        self.retire(tasks);
        p.endpoint = Endpoint::Disconnected;
        p.loading = false;
        p.revert();
        self.phase = Phase::Offline(reason);
        self.drain = false;
        self.closing_tab = false;
        self.disconnect_requested = false;
        self.refresh = None;
    }

    fn poll(
        &mut self,
        p: &mut Panel,
        prefs: &Preferences,
        history: &mut HashMap<Identity, Navigation>,
        retiring: &mut Vec<JoinHandle<()>>,
    ) {
        while let Some(session) = &mut self.session {
            let reason = match session.events.try_recv() {
                Ok(Event::Resolved(id)) => {
                    self.resolved = Some(id);
                    continue;
                }
                Ok(Event::Connected(home)) => {
                    self.phase = Phase::Online;
                    *p = Panel::at(Endpoint::Remote(self.id), home.clone());
                    let nav = self.resolved.as_ref().and_then(|id| history.get(id));
                    let path = p.start_path(nav, prefs.remote_path(&self.target));
                    p.address = address_for(&path);
                    session.load(p.begin(path, Move::Refresh, p.hidden));
                    continue;
                }
                Ok(Event::Candidates(q, names)) => {
                    p.completion.receive(q, names);
                    continue;
                }
                Ok(Event::Listed(req, result)) => {
                    p.complete(req, result);
                    continue;
                }
                Ok(Event::Closed(reason)) => reason,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => Failure::Disconnected,
            };
            self.remember(p, history);
            self.disconnect(p, Some(reason), retiring);
        }
        if !p.loading
            && let Some(path) = self.refresh.take()
            && p.path() == path
            && p.ready()
            && let Some(session) = &self.session
        {
            session.load(p.begin(path, Move::Refresh, p.hidden));
        }
    }
}

impl Server {
    pub fn remember(&mut self, p: &Panel) {
        self.current.remember(p, &mut self.history);
        if self.current.phase == Phase::Online && p.listing.as_ref().is_some_and(|l| !l.partial) {
            self.last = Some(self.current.target.clone());
        }
        for tab in &self.parked {
            tab.connection.remember(&tab.panel, &mut self.history);
        }
    }

    pub fn shutdown(&mut self, runtime: &Handle) {
        self.current.retire(&mut self.retiring);
        for tab in &mut self.parked {
            tab.connection.retire(&mut self.retiring);
        }
        let tasks = mem::take(&mut self.retiring);
        if !tasks.is_empty() {
            runtime.block_on(async {
                for task in tasks {
                    let _ = task.await;
                }
            });
        }
    }

    pub fn start(&mut self, p: &mut Panel, runtime: &Handle, wake: Waker) {
        if let Err(reason) = self.current.target.validate() {
            self.current.phase = Phase::Offline(Some(reason));
            return;
        }
        if let Some(tab) = self
            .parked
            .iter()
            .find(|t| t.connection.target == self.current.target)
        {
            self.switch(p, tab.connection.id);
            if self.current.session.is_some() {
                return;
            }
        }
        self.remember(p);
        self.current.retire(&mut self.retiring);
        self.generation += 1;
        *p = disconnected();
        let target = self.current.target.clone();
        self.current = Connection {
            id: self.generation,
            phase: Phase::Connecting,
            session: Some(Session::start(runtime, target.clone(), wake)),
            target,
            ..Default::default()
        };
    }

    pub fn disconnect(&mut self, p: &mut Panel, reason: Option<Failure>) {
        self.remember(p);
        let close = std::mem::take(&mut self.current.closing_tab);
        self.current.disconnect(p, reason, &mut self.retiring);
        if close {
            self.switch(p, 0);
        }
    }

    pub fn close_tab(&mut self, p: &mut Panel) {
        if self.current.session.is_none() || self.current.drain {
            return;
        }
        self.current.closing_tab = true;
        if self.current.phase == Phase::Online {
            self.current.disconnect_requested = true;
        } else {
            self.disconnect(p, None);
        }
    }

    pub(super) fn switch(&mut self, p: &mut Panel, id: u64) {
        if id != 0 && id == self.current.id {
            return;
        }
        let next = if id == 0 {
            Tab {
                connection: Connection::default(),
                panel: disconnected(),
            }
        } else {
            let Some(i) = self.parked.iter().position(|t| t.connection.id == id) else {
                return;
            };
            self.parked.remove(i)
        };
        self.remember(p);
        let old = Tab {
            connection: mem::replace(&mut self.current, next.connection),
            panel: mem::replace(p, next.panel),
        };
        if old.connection.session.is_some() {
            self.parked.push(old);
        }
        self.hosts.home();
        self.focus_on_switch = self.current.phase == Phase::Online;
        if self.current.phase == Phase::Online {
            self.last = Some(self.current.target.clone());
        }
        p.restore_scroll = true;
        p.changed = true;
    }

    pub fn notify_transfer(&mut self, current: &Panel, host: &Identity, dest: &std::path::Path) {
        let refresh = |c: &mut Connection, p: &Panel| {
            if c.phase == Phase::Online
                && c.resolved.as_ref() == Some(host)
                && (dest.parent() == Some(p.path()) || p.path().starts_with(dest))
            {
                c.refresh = Some(p.path().to_owned());
            }
        };
        refresh(&mut self.current, current);
        for tab in &mut self.parked {
            refresh(&mut tab.connection, &tab.panel);
        }
    }

    pub fn poll(&mut self, p: &mut Panel, queue: &Queue) {
        self.retiring.retain(|t| !t.is_finished());
        let prefs = &self.hosts.prefs;
        for tab in &mut self.parked {
            let conn = &mut tab.connection;
            conn.poll(&mut tab.panel, prefs, &mut self.history, &mut self.retiring);
            if tab.panel.changed {
                conn.remember(&tab.panel, &mut self.history);
                tab.panel.changed = false;
                p.changed = true;
            }
            if conn.drain
                && !queue
                    .jobs
                    .iter()
                    .any(|j| j.active() && Some(&j.plan.host) == conn.resolved.as_ref())
            {
                conn.remember(&tab.panel, &mut self.history);
                conn.disconnect(&mut tab.panel, None, &mut self.retiring);
            }
        }
        self.parked
            .retain(|tab| tab.connection.phase != Phase::Offline(None));
        self.current
            .poll(p, prefs, &mut self.history, &mut self.retiring);
        self.hosts.poll();
    }

    pub fn status(&self, p: &Panel) -> String {
        let c = &self.current;
        let host = c
            .resolved
            .as_ref()
            .map(|id| id.address.as_str())
            .unwrap_or(&c.target.host);
        match c.phase {
            Phase::Idle => trf!(
                "服务器主页  ·  已保存 {} 台  ·  打开的连接 {}",
                "Server home  ·  {} saved  ·  {} open",
                self.hosts.prefs.servers.len(),
                self.parked.len()
            ),
            Phase::Connecting => trf!("正在连接 {host}…", "Connecting to {host}…"),
            Phase::Online if p.listing.is_none() => trf!(
                "SFTP  ·  {host}  ·  尚未加载目录",
                "SFTP  ·  {host}  ·  No directory loaded"
            ),
            Phase::Online => format!("SFTP  ·  {host}  ·  {}", display(p.path().as_os_str())),
            Phase::Offline(_) => tr!(
                "已断开 · 重新连接后会重新读取目录",
                "Disconnected · Reconnect to reload the directory"
            )
            .into(),
        }
    }

    fn tabs(&self, ui: &mut Ui<'_>) -> Option<u64> {
        let mut choice = None;
        let mut connections: Vec<_> = self.parked.iter().map(|t| &t.connection).collect();
        if self.current.session.is_some() {
            connections.push(&self.current);
        }
        connections.sort_by_key(|c| c.id);
        let home = ui
            .button(tr!("主页", "Home"))
            .icon(IconName::Home)
            .small()
            .tooltip(tr!(
                "服务器主页 · 保持已打开的连接",
                "Server home · Keep connections open"
            ));
        let home = if self.current.session.is_none() {
            home.primary()
        } else {
            home.outline()
        };
        if home.clicked() {
            choice = Some(0);
        }
        ui.scroll().flex_row().w_fill().h(24).gap(4).children(|ui| {
            for c in connections {
                let host = &c.target.host;
                let title = self
                    .hosts
                    .prefs
                    .find(&c.target)
                    .map_or(host.as_str(), |v| v.title());
                let icon = match c.phase {
                    Phase::Online => IconName::FolderOpen,
                    Phase::Connecting => IconName::Refresh,
                    _ => IconName::Warning,
                };
                let label = if title.chars().count() > 14 {
                    format!("{}…", title.chars().take(13).collect::<String>())
                } else {
                    title.into()
                };
                let address = c.resolved.as_ref().map_or(host.as_str(), |v| &v.address);
                let button = ui.button(label).icon(icon).small().tooltip(address);
                let button = if self.current.id == c.id {
                    button.primary()
                } else {
                    button.outline()
                };
                if button.clicked() {
                    choice = Some(c.id);
                }
            }
        });
        choice
    }

    pub fn draw(
        &mut self,
        ui: &mut Ui<'_>,
        p: &mut Panel,
        input: PaneInput,
        width: f32,
        runtime: &Handle,
    ) -> Action {
        let mut action = Action::default();
        let mut stop = false;
        let mut start = false;
        let mut switch = None;
        ui.column().fill().gap(8).children(|ui| {
            ui.row().w_fill().gap(5).items_center().children(|ui| {
                switch = self.tabs(ui);
                let c = &self.current;
                if c.session.is_some() {
                    let online = c.phase == Phase::Online;
                    let ink = if online {
                        ui.theme().success
                    } else {
                        ui.theme().accent
                    };
                    if width > 380. {
                        ui.text(if c.drain {
                            tr!("传完断开", "Disconnecting after transfers")
                        } else if online {
                            tr!("已连接", "Connected")
                        } else {
                            tr!("连接中", "Connecting")
                        })
                        .text_color(ink)
                        .text_sm();
                    }
                    stop = ui
                        .button(if online {
                            tr!("断开", "Disconnect")
                        } else {
                            tr!("取消", "Cancel")
                        })
                        .small()
                        .outline()
                        .clicked();
                } else if ui
                    .button(tr!("设置 / Settings", "Settings"))
                    .small()
                    .icon(IconName::Settings)
                    .outline()
                    .clicked()
                {
                    self.hosts.settings();
                }
            });
            let c = &mut self.current;
            match c.phase {
                Phase::Online => {
                    action = ui.key(("server-panel", c.id), |ui| pane(ui, p, 1, input, width));
                }
                Phase::Connecting => {
                    ui.text(trf!("正在连接 {}…", "Connecting to {}…", c.target.host))
                        .muted();
                }
                Phase::Idle | Phase::Offline(_) => {
                    if self.hosts.list_visible() {
                        let offline = c.phase != Phase::Idle;
                        ui.row().w_fill().gap(5).children(|ui| {
                            let host = ui
                                .text_input(&mut c.target.host)
                                .w_fill()
                                .placeholder(tr!("SSH 别名或 用户@主机", "SSH alias or user@host"))
                                .response();
                            let port = ui
                                .text_input(&mut c.target.port)
                                .w(62)
                                .placeholder(tr!("端口", "Port"))
                                .response();
                            let button = ui
                                .button(if offline {
                                    tr!("重连", "Reconnect")
                                } else {
                                    tr!("连接", "Connect")
                                })
                                .primary()
                                .clicked();
                            start = (host.submitted() || port.submitted() || button)
                                && ui.input().preedit.is_empty();
                        });
                        if let Phase::Offline(Some(reason)) = c.phase {
                            if let Some(id) = &c.resolved {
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
                    }
                    if let Some(target) =
                        self.hosts
                            .draw(ui, runtime, width, &c.target, &self.parked, &self.last)
                    {
                        c.target = target;
                        start = true;
                    }
                    if p.listing.is_some() && self.hosts.list_visible() {
                        let path = display(p.path().as_os_str());
                        ui.text(trf!("上次列表 · {path}", "Last listing · {path}"))
                            .w_fill()
                            .truncate()
                            .tooltip(&path)
                            .muted();
                        ui.column().h(96).w_fill().disabled(true).children(|ui| {
                            file_table(ui, p, width, 1, &mut Action::default());
                        });
                    }
                }
            }
        });
        if let Some(id) = switch {
            self.switch(p, id);
            ui.request_repaint();
        } else if stop && self.current.phase == Phase::Online {
            self.current.disconnect_requested = true;
        } else if stop {
            self.disconnect(p, None);
        } else if start {
            self.start(p, runtime, ui.waker());
        }
        action
    }
}
