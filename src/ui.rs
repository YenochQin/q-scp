use crate::directory::{Kind, Listing, display};
use crate::local::Root;
mod drag;
mod hosts;
mod places;
mod server;
mod tasks;
use crate::{
    platform::desktop::{self, Command},
    transfer::Queue,
};

#[derive(Default, PartialEq)]
enum Exit {
    #[default]
    Open,
    Confirm,
    Waiting,
}

use crate::panel::{Endpoint, Move, Panel, Request, Selection};
use cpui::{App, IconName, Key, Shortcut, TableColumn, Ui, Window};
use drag::{Drag, Origin, Zone};
use server::{Phase, Server};
use std::{
    io,
    path::PathBuf,
    sync::mpsc::{self, Receiver, SyncSender},
};
use tokio::runtime::Handle;

enum Event {
    Listed(usize, Request, io::Result<Listing>),
    Candidates(usize, crate::completion::Query, Vec<std::ffi::OsString>),
    Copied {
        target: usize,
        path: PathBuf,
        result: String,
    },
}

pub struct Browser {
    panels: [Panel; 2],
    server: Option<Server>,
    notice: &'static str,
    tx: SyncSender<Event>,
    rx: Receiver<Event>,
    runtime: Handle,
    started: bool,
    active: usize,
    focus: Option<usize>,
    split: f32,
    copying: bool,
    status: String,
    queue: Queue,
    local_refresh: Option<PathBuf>,
    last_f5: Option<(usize, std::time::Instant)>,
    exit: Exit,
    state: places::Persistence,
    drag: Option<Drag>,
    menu: desktop::Menu,
    display: Option<(f32, f32, f32)>,
}

impl Browser {
    pub fn new(roots: [Root; 2], notice: &'static str, runtime: Handle) -> Self {
        Self::init(roots.map(Panel::new), notice, runtime, None)
    }

    pub fn with_profiles(mut self, dir: Option<PathBuf>) -> Self {
        if let Some(server) = &mut self.server {
            server.hosts.load(dir);
        }
        self
    }
    pub fn fonts(&self) -> cpui::FontSet {
        crate::profiles::fonts(
            self.server
                .as_ref()
                .map_or("", |s| &s.hosts.prefs.font_family),
        )
    }
    pub fn desktop(home: PathBuf, runtime: Handle) -> Self {
        let panels = [
            Panel::at(Endpoint::Desktop, home),
            Panel::at(Endpoint::Disconnected, "/".into()),
        ];
        let mut server = Server::default();
        if crate::platform::ssh_program().is_none() {
            server.current.phase = Phase::Offline(Some(crate::remote::Failure::Missing));
        }
        Self::init(panels, "SSH / SFTP", runtime, Some(server))
    }

    fn init(
        panels: [Panel; 2],
        notice: &'static str,
        runtime: Handle,
        server: Option<Server>,
    ) -> Self {
        let (tx, rx) = mpsc::sync_channel(8);
        let desktop = server.is_some();
        Self {
            panels,
            server,
            notice,
            tx,
            rx,
            runtime,
            started: false,
            active: 0,
            focus: Some(0),
            split: 0.,
            copying: false,
            status: if desktop {
                String::new()
            } else {
                tr!(
                    "同名不覆盖 · 复制文件夹时包含隐藏项",
                    "Existing files are kept · Folder copies include hidden files"
                )
                .into()
            },
            queue: Queue::default(),
            local_refresh: None,
            last_f5: None,
            exit: Exit::Open,
            state: Default::default(),
            drag: None,
            menu: Default::default(),
            display: None,
        }
    }

    fn load(&self, ui: &Ui<'_>, side: usize, request: Request) {
        if matches!(request.endpoint, Endpoint::Remote(_)) {
            if let Some(session) = self
                .server
                .as_ref()
                .and_then(|s| s.current.session.as_ref())
            {
                session.load(request);
            }
            return;
        }
        let tx = self.tx.clone();
        let wake = ui.waker();
        self.runtime.spawn_blocking(move || {
            let mut request = request;
            let result = request.local_list(|request, preview| {
                let _ = tx.send(Event::Listed(side, request.clone(), Ok(preview)));
                wake.wake();
            });
            let _ = tx.send(Event::Listed(side, request, result));
            wake.wake();
        });
    }

    fn suggest(&self, ui: &Ui<'_>, side: usize, query: crate::completion::Query) {
        let root = match &self.panels[side].endpoint {
            Endpoint::Demo(root) => Some(root.clone()),
            Endpoint::Desktop => None,
            Endpoint::Disconnected => return,
            Endpoint::Remote(_) => {
                if let Some(session) = self
                    .server
                    .as_ref()
                    .and_then(|s| s.current.session.as_ref())
                {
                    session.queries.send_replace(Some(query));
                }
                return;
            }
        };
        let tx = self.tx.clone();
        let wake = ui.waker();
        self.runtime.spawn_blocking(move || {
            let names = crate::local::directories(root.as_ref(), &query.parent).unwrap_or_default();
            let _ = tx.send(Event::Candidates(side, query, names));
            wake.wake();
        });
    }

    fn refresh(&mut self, ui: &Ui<'_>, side: usize) {
        let p = &mut self.panels[side];
        let req = p.begin(p.path().to_owned(), Move::Refresh, p.hidden);
        self.load(ui, side, req);
    }

    fn drain(&mut self, ui: &Ui<'_>) {
        while let Ok(event) = self.rx.try_recv() {
            match event {
                Event::Candidates(side, q, names) => self.panels[side].completion.receive(q, names),
                Event::Listed(side, req, result) => self.panels[side].complete(req, result),
                Event::Copied {
                    target,
                    path,
                    result,
                } => {
                    self.copying = false;
                    self.status = result;
                    let p = &self.panels[target];
                    if p.path() == path && p.ready() {
                        self.refresh(ui, target);
                    }
                }
            }
        }
    }

    fn update_jobs(&mut self, ui: &mut Ui<'_>) {
        let finished = self.queue.pump(&self.runtime, ui.waker());
        for i in finished {
            let job = &self.queue.jobs[i];
            let side = job.plan.target_side();
            let p = &self.panels[side];
            let dest = &job.result.as_ref().unwrap().destination;
            if dest.as_os_str().is_empty() {
                continue;
            }
            if side == 1 {
                if let Some(server) = &mut self.server {
                    server.notify_transfer(p, &job.plan.host, dest);
                }
            } else if dest.parent() == Some(p.path()) || p.path().starts_with(dest) {
                self.local_refresh = Some(p.path().to_owned());
            }
        }
        if !self.panels[0].loading
            && let Some(path) = self.local_refresh.take()
            && self.panels[0].path() == path
            && self.panels[0].ready()
        {
            self.refresh(ui, 0);
        }
        if self.exit == Exit::Waiting && !self.queue.busy() {
            ui.quit();
            return;
        }
        if self.exit == Exit::Confirm {
            ui.row().w_fill().gap(8).p(8).items_center().children(|ui| {
                ui.text(tr!("仍有传输任务", "Transfers are still active"));
                if ui.button(tr!("传完退出", "Quit when done")).clicked() {
                    self.exit = Exit::Waiting;
                }
                if ui
                    .button(tr!("取消任务并退出", "Cancel transfers and quit"))
                    .danger()
                    .clicked()
                {
                    self.exit = Exit::Waiting;
                    self.queue.cancel_all();
                }
                if ui.button(tr!("返回", "Back")).clicked() {
                    self.exit = Exit::Open;
                }
            });
        } else if self.exit == Exit::Waiting {
            ui.row().gap(8).items_center().children(|ui| {
                ui.text(tr!(
                    "任务结束后退出，等待中的冲突仍需处理",
                    "Quitting after transfers. Resolve pending conflicts first."
                ));
                if ui.button(tr!("返回", "Back")).small().clicked() {
                    self.exit = Exit::Open;
                }
            });
        }
        let Some(server) = &mut self.server else {
            return;
        };
        if server.current.disconnect_requested || server.current.drain {
            let mut related = self
                .queue
                .jobs
                .iter_mut()
                .filter(|j| j.active() && Some(&j.plan.host) == server.current.resolved.as_ref())
                .peekable();
            if related.peek().is_none() {
                server.disconnect(&mut self.panels[1], None);
            } else if server.current.disconnect_requested {
                let mut disconnect = false;
                ui.row().w_fill().gap(6).p(6).items_center().children(|ui| {
                    ui.text(tr!("当前服务器有活动任务", "Active transfers"))
                        .text_sm();
                    if ui
                        .button(tr!("传完断开", "Disconnect when done"))
                        .small()
                        .clicked()
                    {
                        server.current.drain = true;
                        server.current.disconnect_requested = false;
                    }
                    if ui
                        .button(tr!("切换服务器，保留任务", "Keep transfers"))
                        .small()
                        .clicked()
                    {
                        disconnect = true;
                    }
                    if ui
                        .button(tr!("取消任务并断开", "Cancel and disconnect"))
                        .small()
                        .danger()
                        .clicked()
                    {
                        for job in related {
                            job.cancel();
                        }
                        server.current.drain = true;
                        server.current.disconnect_requested = false;
                    }
                    if ui.button(tr!("返回", "Back")).small().clicked() {
                        server.current.closing_tab = false;
                        server.current.disconnect_requested = false;
                    }
                });
                if disconnect {
                    server.disconnect(&mut self.panels[1], None);
                }
            }
        }
    }

    fn copy(&mut self, ui: &mut Ui<'_>, selection: Selection) {
        let source = selection.source;
        if let Some(s) = &self.server {
            if s.current.phase == Phase::Online
                && !s.current.drain
                && !s.current.disconnect_requested
                && self.exit == Exit::Open
                && let Some(host) = &s.current.resolved
            {
                if let Err(reason) = self.queue.enqueue(&self.panels, &selection, host) {
                    self.status = reason.into();
                } else {
                    self.status.clear();
                }
                ui.request_repaint();
            }
            return;
        }
        if self.copying {
            return;
        }
        let target = 1 - source;
        let batch = match self.panels[source].batch_into(&self.panels[target], &selection) {
            Ok(batch) => batch,
            Err(reason) => {
                self.status = reason.into();
                return;
            }
        };
        self.copying = true;
        let path = batch.destination.path.clone();
        let label = format!("{} · {}", direction(source), display(path.as_os_str()));
        self.status = trf!(
            "正在复制 {} 项 · {label}",
            "Copying {} items · {label}",
            batch.entries.len()
        );
        let tx = self.tx.clone();
        let wake = ui.waker();
        self.runtime.spawn_blocking(move || {
            let mut failures = vec![];
            for entry in &batch.entries {
                if let Err(e) = batch.copy(entry) {
                    failures.push(format!("{} · {e}", display(&entry.name)));
                }
            }
            let n = failures.len();
            let count = batch.entries.len() - n;
            let result = if n == 0 {
                trf!("完成 {count} 项 · {label}", "{count} completed · {label}")
            } else {
                trf!(
                    "完成 {count} 项，失败 {n} 项 · {}",
                    "{count} completed, {n} failed · {}",
                    failures.join(" | ")
                )
            };
            let _ = tx.send(Event::Copied {
                target,
                path,
                result,
            });
            wake.wake();
        });
    }
}

fn direction(side: usize) -> &'static str {
    if side == 0 {
        tr!("上传 → 服务器（本机模拟）", "Upload → Server (local demo)")
    } else {
        tr!("下载 → 本机", "Download → Local")
    }
}

#[derive(Default)]
struct Action {
    request: Option<Request>,
    focused: bool,
    copy: bool,
    hover: Option<Zone>,
    released: bool,
    query: Option<crate::completion::Query>,
}

// All table and pointer coordinates are CPUI logical pixels, including on Retina.
const ROW_HEIGHT: f32 = 32.;
#[derive(Clone, Copy)]
struct PaneInput {
    active: bool,
    focus: bool,
    command: Option<Command>,
}

fn file_table(
    ui: &mut Ui<'_>,
    p: &mut Panel,
    width: f32,
    side: usize,
    action: &mut Action,
) -> cpui::TableResponse {
    let color = ui.theme().accent;
    let draggable = p.ready() && crate::platform::require_transfer().is_ok();
    let entries = p.listing.as_ref().map_or(&[][..], |l| &l.entries[..]);
    let mut columns = vec![TableColumn::new(tr!("名称", "Name"))];
    if width >= 350. {
        columns.push(TableColumn::new(tr!("大小", "Size")).w(96));
    }
    ui.table(&columns, entries.len())
        .row_height(ROW_HEIGHT)
        .h_fill()
        .selected(&mut p.cursor)
        .selection(&mut p.selected)
        .show(|row, i| {
            let entry = &entries[i];
            let name = display(&entry.name);
            let response = row.response();
            row.tooltip(&name);
            row.cell(|ui| {
                if draggable {
                    ui.drag_source(&response, || Origin { side, row: i });
                }
                let over = drag::target(ui, &response, Zone::Row(i), action);
                let accepted = over
                    && entry.kind == Kind::Directory
                    && ui.drag_payload::<Origin>().is_some_and(|o| o.side != side);
                let (icon, ink, suffix) = match entry.kind {
                    Kind::Directory => (IconName::Folder, color, "/"),
                    Kind::File => (IconName::File, ui.theme().foreground, ""),
                    Kind::Link => (IconName::Link, ui.theme().muted, tr!(" [链接]", " [link]")),
                    Kind::Unknown => (
                        IconName::File,
                        ui.theme().muted,
                        tr!(" [未知]", " [unknown]"),
                    ),
                    Kind::Unsupported => (
                        IconName::Warning,
                        ui.theme().danger,
                        tr!(" [不支持]", " [unsupported]"),
                    ),
                };
                let band = if accepted {
                    color.alpha(0.23)
                } else {
                    color.alpha(0.)
                };
                ui.row()
                    .w_fill()
                    .gap(7)
                    .items_center()
                    .bg(band)
                    .children(|ui| {
                        if accepted {
                            ui.icon(IconName::ArrowLeftRight).size(15);
                        }
                        ui.icon(icon).size(15).text_color(ink);
                        ui.text(format_args!("{name}{suffix}"))
                            .w_fill()
                            .truncate()
                            .text_color(ink);
                    });
            });
            if columns.len() > 1 {
                if entry.kind == Kind::File {
                    if let Some(size) = entry.size {
                        row.text(format_args!("{} B", size)).muted();
                    } else {
                        row.text(tr!("未知", "Unknown")).muted();
                    }
                } else {
                    row.text("—").muted();
                }
            }
        })
}

fn pane(ui: &mut Ui<'_>, p: &mut Panel, side: usize, input: PaneInput, width: f32) -> Action {
    let PaneInput {
        active,
        focus,
        command,
    } = input;
    let mut action = Action::default();
    let mut focus_table = focus;
    let color = ui.theme().accent;
    let remote = matches!(p.endpoint, Endpoint::Remote(_));
    let title = if side == 0 {
        tr!("本机", "Local")
    } else if remote {
        tr!("服务器", "Server")
    } else {
        tr!("服务器 · 本机模拟", "Server · Local demo")
    };
    let composing = !ui.input().preedit.is_empty();
    let edit = active
        && !composing
        && !ui.is_dragging()
        && (command == Some(Command::Path) || Command::Path.pressed(ui));
    if command == Some(Command::SelectAll)
        && let Some(listing) = &p.listing
    {
        p.selected = (0..listing.entries.len()).collect();
        p.cursor = p.selected.first().copied();
        focus_table = true;
    }
    let mut nav = None;
    let address_blocked = p.loading && !remote;
    let mut hidden = p.hidden;
    ui.column().fill().gap(9).children(|ui| {
        ui.row().w_fill().gap(7).items_center().children(|ui| {
            let ink = if active { color } else { ui.theme().foreground };
            ui.icon(if side == 0 {
                IconName::Monitor
            } else {
                IconName::Server
            })
            .size(18)
            .text_color(ink);
            if active {
                ui.heading(title).text_color(color);
            } else {
                ui.heading(title);
            }
            ui.spacer();
            if let Some(path) = places::favorites(ui, p, width) {
                p.revert();
                nav = Some((path, Move::Visit));
            }
            if ui
                .button(if p.hidden {
                    tr!("隐藏点文件", "Hide dotfiles")
                } else {
                    tr!("显示点文件", "Show dotfiles")
                })
                .ghost()
                .small()
                .disabled(p.loading || p.dirty())
                .clicked()
            {
                hidden = !hidden;
                nav = Some((p.path().to_owned(), Move::Refresh));
            }
        });
        let blocked = p.loading || p.dirty();
        if !blocked && matches!(command, Some(Command::Hidden | Command::Refresh)) {
            hidden ^= command == Some(Command::Hidden);
            nav = Some((p.path().to_owned(), Move::Refresh));
        }
        ui.row().gap(4).children(|ui| {
            if (remote || matches!(p.endpoint, Endpoint::Desktop))
                && ui
                    .button(tr!("起始", "Home"))
                    .outline()
                    .small()
                    .tooltip(tr!("返回登录后的起始目录", "Return to the login directory"))
                    .clicked()
            {
                p.revert();
                nav = Some((p.home.clone(), Move::Visit));
            }
            if ui
                .button("←")
                .outline()
                .small()
                .tooltip(tr!("后退", "Back"))
                .disabled(blocked || p.back.is_empty())
                .clicked()
            {
                nav = Some((p.back.last().unwrap().clone(), Move::Back));
            }
            if ui
                .button("→")
                .outline()
                .small()
                .tooltip(tr!("前进", "Forward"))
                .disabled(blocked || p.forward.is_empty())
                .clicked()
            {
                nav = Some((p.forward.last().unwrap().clone(), Move::Forward));
            }
            if ui
                .button(tr!("上级", "Up"))
                .icon(IconName::ArrowUp)
                .outline()
                .small()
                .disabled(blocked || p.path().parent().is_none())
                .clicked()
            {
                nav = Some((p.path().parent().unwrap().to_owned(), Move::Visit));
            }
            if ui
                .button(tr!("刷新", "Refresh"))
                .icon(IconName::Refresh)
                .outline()
                .small()
                .disabled(blocked)
                .clicked()
            {
                nav = Some((p.path().to_owned(), Move::Refresh));
            }
        });
        let addr = ui.row().w_fill().gap(5).children(|ui| {
            let revert =
                p.completion.focused && ui.input().preedit.is_empty() && ui.take_key(Key::Escape);
            let addr = ui
                .text_input(&mut p.address)
                .w_fill()
                .disabled(address_blocked)
                .clearable()
                .placeholder(if side == 0 {
                    tr!("输入或粘贴本机路径", "Enter or paste a local path")
                } else {
                    tr!("输入或粘贴服务器路径", "Enter or paste a server path")
                })
                .response();
            drag::target(ui, &addr, Zone::Current, &mut action);
            if edit && !address_blocked {
                ui.focus(&addr);
                ui.select_text(&addr, 0..p.address.len());
            }
            p.completion.focused = addr.focused() || edit;
            if addr.focused() {
                action.focused = true;
                if p.dirty()
                    && ui.input().preedit.is_empty()
                    && let Some(listing) = &p.listing
                {
                    p.completion
                        .edit(&p.address, &p.home, listing, p.hidden, remote);
                    action.query = p.completion.due(ui);
                    if p.completion.tab && !p.completion.candidates.is_empty() {
                        p.completion.accept(&mut p.address, 0);
                        ui.focus(&addr);
                        ui.select_text(&addr, p.address.len()..p.address.len());
                        p.completion.tab = false;
                    }
                } else if !p.dirty() {
                    p.completion.invalidate();
                }
            }
            let go = ui
                .button(tr!("跳转", "Go"))
                .outline()
                .disabled(address_blocked)
                .clicked();
            if (addr.submitted() || go) && ui.input().preedit.is_empty() {
                action.request = p.submit();
                focus_table = action.request.is_some();
            } else if revert {
                p.revert();
                focus_table = true;
            }
            addr
        });
        if !p.completion.candidates.is_empty() && p.dirty() && !p.loading {
            ui.row().w_fill().gap(4).children(|ui| {
                for i in 0..p
                    .completion
                    .candidates
                    .len()
                    .min(if width < 440. { 2 } else { 3 })
                {
                    let name = &p.completion.candidates[i];
                    if ui
                        .button(format_args!("{name}/"))
                        .w_fill()
                        .small()
                        .outline()
                        .tooltip(name)
                        .clicked()
                    {
                        p.completion.accept(&mut p.address, i);
                        ui.focus(&addr);
                        ui.select_text(&addr, p.address.len()..p.address.len());
                        break;
                    }
                }
            });
        }
        let table = file_table(ui, p, width, side, &mut action);
        let response = table.response();
        if p.restore_scroll && !p.loading {
            ui.set_top_row(&response, p.scroll.0, p.scroll.1);
            p.restore_scroll = false;
        } else if !p.restore_scroll {
            p.scroll = ui.top_row(&response);
        }
        let zone = if ui
            .input()
            .pointer
            .is_some_and(|(_, y)| y < response.rect().y + ROW_HEIGHT + 1.)
        {
            Zone::Invalid
        } else {
            Zone::Current
        };
        drag::target(ui, &response, zone, &mut action);
        if response.focused() || response.clicked() {
            action.focused = true;
        }
        if !composing
            && !edit
            && let Some(i) = table.activated()
            && (!blocked || (!p.dirty() && p.listing.as_ref().is_some_and(|l| l.partial)))
            && let Some(entry) = p.listing.as_ref().and_then(|l| l.entries.get(i))
            && entry.kind == Kind::Directory
        {
            nav = Some((p.space().join(p.path(), &entry.name), Move::Visit));
        }
        if response.focused() && !composing && !edit && command.is_none() && !ui.is_dragging() {
            action.copy = ui.key_pressed(Key::F5) && ui.input().text.is_empty();
            if ui.key_pressed(Key::Escape) {
                p.revert();
                p.selected.clear();
                p.cursor = None;
            }
            if !blocked {
                if ui.key_pressed(Key::Backspace)
                    && let Some(parent) = p.path().parent()
                {
                    nav = Some((parent.to_owned(), Move::Visit));
                } else if Command::Hidden.pressed(ui) || Command::Refresh.pressed(ui) {
                    hidden ^= Command::Hidden.pressed(ui);
                    nav = Some((p.path().to_owned(), Move::Refresh));
                } else if (ui.shortcut_pressed(Shortcut::new(Key::Left).alt()) || ui.back_pressed())
                    && let Some(path) = p.back.last()
                {
                    nav = Some((path.clone(), Move::Back));
                } else if (ui.shortcut_pressed(Shortcut::new(Key::Right).alt())
                    || ui.forward_pressed())
                    && let Some(path) = p.forward.last()
                {
                    nav = Some((path.clone(), Move::Forward));
                }
            }
        }
        if let Some((path, movement)) = nav {
            action.request = Some(p.begin(path, movement, hidden));
            focus_table = true;
        }
        if focus_table && !edit {
            ui.focus(&response);
            action.focused = true;
        }
        if p.loading
            && let Some(listing) = p.listing.as_ref().filter(|l| l.partial)
        {
            ui.text(trf!(
                "正在读取 · 全选仅含已加载的 {} 项",
                "Loading · Select all includes only the {} loaded entries",
                listing.entries.len()
            ))
            .muted()
            .text_sm();
        } else if p.loading {
            ui.text(tr!("正在读取…", "Loading…")).muted();
        } else if let Some(err) = &p.error {
            let danger = ui.theme().danger;
            ui.text(err)
                .w_fill()
                .truncate()
                .text_color(danger)
                .tooltip(err);
        } else if p.listing.as_ref().is_some_and(|l| l.partial) {
            ui.text(tr!(
                "目录不完整，请刷新",
                "Incomplete listing. Refresh to retry."
            ))
            .muted();
        } else {
            ui.text(trf!(
                "共 {} 项  ·  已选 {} 项",
                "{} items  ·  {} selected",
                p.listing.as_ref().map_or(0, |l| l.entries.len()),
                p.selected.len()
            ))
            .muted();
        }
    });
    action
}

impl Drop for Browser {
    fn drop(&mut self) {
        self.save_state();
        self.queue.shutdown(&self.runtime);
        if let Some(server) = &mut self.server {
            server.shutdown(&self.runtime);
        }
    }
}

impl App for Browser {
    // AppKit's Quit request uses close_requested and exits the event loop.
    // Closing the last window alone leaves the app available via its Dock icon.
    #[cfg(target_os = "macos")]
    fn update(&mut self, app: &mut cpui::AppControl<'_>) {
        if app.windows().is_empty() {
            self.menu.suspend();
            if app.reopened() {
                match crate::window_options(self.fonts()) {
                    Ok(options) => {
                        self.focus = Some(self.active);
                        for p in &mut self.panels {
                            p.restore_scroll = true;
                            p.completion.focused = false;
                        }
                        app.open_window(Window::MAIN, options);
                    }
                    Err(error) => {
                        eprintln!(
                            "{}",
                            trf!("无法恢复窗口 · {error}", "Cannot restore window · {error}")
                        );
                        app.quit();
                    }
                }
            }
        } else if app.reopened() {
            app.focus_window(Window::MAIN);
        }
    }

    fn close_requested(&mut self, _: Window) -> bool {
        if self.queue.busy() {
            self.exit = Exit::Confirm;
            return false;
        }
        if self.copying {
            self.status = tr!(
                "正在复制，请等待完成后关闭",
                "Copy in progress. Wait before closing."
            )
            .into();
        }
        if !self.copying {
            self.drag = None;
            self.save_state();
        }
        !self.copying
    }

    fn ui(&mut self, ui: &mut Ui<'_>) {
        let composing = !ui.input().preedit.is_empty();
        if composing {
            // Keep composition keys out of CPUI's table and default-button routing.
            for key in [Key::Tab, Key::Enter, Key::Escape, Key::F5, Key::SelectAll] {
                ui.take_key(key);
            }
        }
        self.drain(ui);
        self.update_jobs(ui);
        if let Some(server) = &mut self.server {
            let was_online = server.current.phase == Phase::Online;
            server.poll(&mut self.panels[1], &self.queue);
            if (!was_online || std::mem::take(&mut server.focus_on_switch))
                && server.current.phase == Phase::Online
            {
                self.focus = Some(1);
            }
            if server.current.phase != Phase::Online {
                self.active = 0;
            }
        }
        ui.set_locale(crate::language::Language::current().locale());
        ui.set_title(crate::window_title());
        let browsing = self.server.is_some();
        let connected = self
            .server
            .as_ref()
            .is_none_or(|s| s.current.phase == Phase::Online);
        let (width, height) = ui.window_size();
        let geometry = (width, height, ui.scale_factor());
        if self
            .display
            .replace(geometry)
            .is_some_and(|last| last != geometry)
        {
            for p in &mut self.panels {
                p.restore_scroll = true;
            }
            if let Some(drag) = &mut self.drag {
                drag.invalidate();
            }
        }
        let controls_width =
            if crate::language::Language::current() == crate::language::Language::English {
                132.
            } else {
                110.
            };
        let available = width - 42. - controls_width;
        if !self.started {
            self.started = true;
            if self.split <= 0. {
                self.split = available / 2.;
            }
            let configured = self
                .server
                .as_ref()
                .map_or("", |s| s.hosts.prefs.local_start.as_str());
            let p = &mut self.panels[0];
            let path = p.start_path(self.state.local.as_ref(), configured);
            p.address = crate::panel::address_for(&path);
            let req = p.begin(path, Move::Refresh, p.hidden);
            self.load(ui, 0, req);
            if !browsing {
                self.refresh(ui, 1);
            }
        }
        if !composing && self.panels[self.active].completion.focused && ui.take_key(Key::Tab) {
            self.panels[self.active].completion.tab = true;
        } else if connected && !composing && ui.take_key(Key::Tab) {
            self.focus = Some(1 - self.active);
        }
        let focus = self.focus.take();
        let active = self.active;
        let mut pressed = None;
        let mut hovered = None;
        let mut actions = [Action::default(), Action::default()];
        let transfer_support = crate::platform::require_transfer();
        let enabled = [0, 1].map(|i| {
            transfer_support.is_ok()
                && connected
                && !composing
                && !self.copying
                && self.exit == Exit::Open
                && self
                    .server
                    .as_ref()
                    .is_none_or(|s| !s.current.drain && !s.current.disconnect_requested)
                && self.panels[i].check(&self.panels[1 - i]).is_ok()
        });
        let has_session = self
            .server
            .as_ref()
            .is_some_and(|s| s.current.session.is_some());
        let can_command = !composing
            && !ui.is_dragging()
            && self.exit == Exit::Open
            && self
                .server
                .as_ref()
                .is_none_or(|s| !s.current.disconnect_requested && !s.current.drain);
        let panel = &self.panels[active];
        let can_browse = panel.ready() && !panel.completion.focused;
        let can_edit =
            !(panel.loading && matches!(panel.endpoint, Endpoint::Desktop | Endpoint::Demo(_)));
        let can_select = can_browse
            && panel
                .listing
                .as_ref()
                .is_some_and(|l| !l.entries.is_empty());
        let editing = self.panels.iter().any(|p| p.completion.focused);
        let allowed = |cmd| {
            can_command
                && match cmd {
                    Command::Path => can_edit,
                    Command::SelectAll => can_select,
                    Command::Refresh | Command::Hidden => can_browse,
                    Command::Upload => enabled[0] && !editing,
                    Command::Download => enabled[1] && !editing,
                    Command::Home | Command::CloseTab => has_session,
                }
        };
        let mut menu_command = None;
        let left_width = self.split.clamp(285., (available - 285.).max(285.));
        let [left, right] = &mut self.panels;
        let [a, b] = &mut actions;
        ui.column().fill().p(16).gap(12).children(|ui| {
            ui.row().w_fill().gap(16).items_center().children(|ui| {
                let accent = ui.theme().accent;
                ui.icon(IconName::ArrowLeftRight)
                    .size(20)
                    .text_color(accent);
                ui.heading("q-scp");
                ui.text(self.notice).muted();
                if !self.state.records.is_empty() {
                    places::recovery(
                        ui,
                        &mut self.state,
                        &mut self.queue,
                        self.server.as_ref(),
                        right,
                    );
                }
                if let Some(warning) = self.state.warning() {
                    let danger = ui.theme().danger;
                    ui.text(tr!("状态未完整保存", "State not fully saved"))
                        .text_color(danger)
                        .tooltip(warning);
                }
                ui.spacer();
                ui.text(desktop::hint(width >= 1000.)).muted().text_sm();
                menu_command = self.menu.draw(ui, allowed);
                if allowed(Command::CloseTab) && Command::CloseTab.pressed(ui) {
                    menu_command = Some(Command::CloseTab);
                }
            });
            let pane_input = |side| PaneInput {
                active: active == side,
                focus: focus == Some(side),
                command: menu_command.filter(|_| active == side),
            };
            ui.resizable(&mut self.split)
                .min(285)
                .min_rest(285. + controls_width)
                .first(|ui| {
                    *a = pane(ui, left, 0, pane_input(0), left_width);
                })
                .second(|ui| {
                    ui.row().fill().children(|ui| {
                        ui.column()
                            .w(controls_width)
                            .h_fill()
                            .px(10)
                            .gap(14)
                            .justify_center()
                            .children(|ui| {
                                for (i, label) in [tr!("上传 →", "Upload →"), tr!("← 下载", "← Download")].iter().enumerate() {
                                    let button = ui
                                        .button(label)
                                        .w_fill()
                                        .primary()
                                        .disabled(!enabled[i])
                                        .response();
                                    if button.hovered() {
                                        hovered = Some(i);
                                    }
                                    if button.clicked() {
                                        pressed = Some(i);
                                    }
                                }
                            });
                        *b = if let Some(server) = &mut self.server {
                            server.draw(
                                ui,
                                right,
                                pane_input(1),
                                available - left_width,
                                &self.runtime,
                            )
                        } else {
                            pane(ui, right, 1, pane_input(1), available - left_width)
                        };
                    });
                });
            let side = hovered.unwrap_or({
                match (left.selected.is_empty(), right.selected.is_empty()) {
                    (false, true) => 0,
                    (true, false) => 1,
                    _ => active,
                }
            });
            let (source, dest) = if side == 0 {
                (&*left, &*right)
            } else {
                (&*right, &*left)
            };
            if let Some(origin) = ui.drag_payload::<Origin>().copied()
                && self.drag.is_none()
            {
                self.drag = Some(Drag::start_pair([left, right], origin));
            }
            let hint = if let Some(d) = &self.drag {
                ui.drag_preview(|ui| {
                    let verb = if d.source == 0 {
                        tr!("上传 →", "Upload →")
                    } else {
                        tr!("← 下载", "← Download")
                    };
                    ui.text(format_args!("{verb}  {}", d.caption))
                        .w(188)
                        .truncate();
                });
                let dest = d.hint([left, right], [a, b]);
                if let Some(host) = self
                    .server
                    .as_ref()
                    .and_then(|s| s.current.resolved.as_ref())
                {
                    format!("{} · {dest}", host.address)
                } else {
                    dest
                }
            } else if let Some(server) = &self.server {
                if connected
                    && let Some(host) = &server.current.resolved
                    && let Ok(path) = source.hint(dest)
                {
                    let direction = if side == 0 {
                        tr!("上传 → 服务器", "Upload → Server")
                    } else {
                        tr!("下载 → 本机", "Download → Local")
                    };
                    format!("{direction} · {} · {path}", host.address)
                } else {
                    server.status(right)
                }
            } else {
                match source.hint(dest) {
                    Ok(path) => format!("{}  ·  {path}", direction(side)),
                    Err(reason) => format!("{}  ·  {reason}", direction(side)),
                }
            };
            ui.row()
                .w_fill()
                .p(10)
                .rounded_md()
                .bg_muted()
                .children(|ui| {
                    ui.text(&hint).w_fill().truncate().tooltip(&hint);
                });
            if !self.queue.jobs.is_empty() {
                tasks::draw(ui, &mut self.queue);
            } else {
                let detail = if let Err(reason) = transfer_support {
                    reason
                } else if browsing && self.status.is_empty() {
                    tr!("复制目录包含隐藏项 · 如两端共享存储，请先确认源与目标不重叠", "Folder copies include hidden files · On shared storage, check that source and destination do not overlap")
                } else {
                    &self.status
                };
                ui.text(detail)
                    .w_fill()
                    .truncate()
                    .tooltip(detail)
                    .text_sm();
            }
        });
        if let Some(server) = &mut self.server {
            match menu_command {
                Some(Command::CloseTab) => server.close_tab(&mut self.panels[1]),
                Some(Command::Home) => server.switch(&mut self.panels[1], 0),
                _ => (),
            }
            if matches!(menu_command, Some(Command::CloseTab | Command::Home)) {
                ui.request_repaint();
            }
        }
        if actions.iter().any(|a| a.released) && !composing && menu_command.is_none() {
            if let Some(d) = self.drag.take() {
                match d.finish(&self.panels, &actions) {
                    Ok(selection) => self.copy(ui, selection),
                    Err(reason) => self.status = reason.into(),
                }
            }
        } else if !ui.is_dragging() {
            self.drag = None;
        }
        for (side, action) in actions.into_iter().enumerate() {
            if action.focused {
                self.active = side;
            }
            if let Some(q) = action.query {
                self.suggest(ui, side, q);
            }
            if let Some(req) = action.request {
                self.load(ui, side, req);
            }
            if action.copy && menu_command.is_none() && self.drag.is_none() && enabled[side] {
                // CPUI provides key presses but no physical key-up event.
                let now = std::time::Instant::now();
                let repeated = self
                    .last_f5
                    .is_some_and(|(old, t)| old == side && now.duration_since(t).as_millis() < 750);
                self.last_f5 = Some((side, now));
                if !repeated {
                    pressed = Some(side);
                }
            }
        }
        if self.panels.iter().any(|p| p.changed) {
            self.save_state();
            for p in &mut self.panels {
                p.changed = false;
            }
        }
        let transfer = match menu_command {
            Some(Command::Upload) => Some(0),
            Some(Command::Download) => Some(1),
            Some(_) => None,
            None => pressed,
        };
        if !composing
            && let Some(side) = transfer
            && enabled[side]
        {
            self.copy(ui, Selection::selected(side, &self.panels[side]));
        }
    }
}

#[cfg(all(test, unix))]
mod tests;
