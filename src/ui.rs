use crate::local::{Kind, Listing, Root, display};
use crate::panel::{Move, Panel, Request};
use cpui::{App, IconName, Key, Shortcut, TableColumn, Ui, Window};
use std::{
    io,
    path::PathBuf,
    sync::mpsc::{self, Receiver, SyncSender},
};
use tokio::runtime::Handle;

enum Event {
    Listed(usize, Request, io::Result<Listing>),
    Copied {
        target: usize,
        path: PathBuf,
        result: String,
    },
}

pub struct Browser {
    panels: [Panel; 2],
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
}

impl Browser {
    pub fn new(roots: [Root; 2], notice: &'static str, runtime: Handle) -> Self {
        let (tx, rx) = mpsc::sync_channel(8);
        Self {
            panels: roots.map(Panel::new),
            notice,
            tx,
            rx,
            runtime,
            started: false,
            active: 0,
            focus: Some(0),
            split: 0.,
            copying: false,
            status: "同名不覆盖 · 复制文件夹时包含隐藏项".into(),
        }
    }

    fn load(&self, ui: &Ui<'_>, side: usize, request: Request) {
        let tx = self.tx.clone();
        let wake = ui.waker();
        self.runtime.spawn_blocking(move || {
            let result = request.root.list(&request.path, request.hidden);
            let _ = tx.send(Event::Listed(side, request, result));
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

    fn copy(&mut self, ui: &Ui<'_>, source: usize) {
        if self.copying {
            return;
        }
        let target = 1 - source;
        let batch = match self.panels[source].batch(&self.panels[target]) {
            Ok(batch) => batch,
            Err(reason) => {
                self.status = reason.into();
                return;
            }
        };
        self.copying = true;
        let path = batch.destination.path.clone();
        let label = format!("{} · {}", direction(source), display(path.as_os_str()));
        self.status = format!("正在复制 {} 项 · {label}", batch.entries.len());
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
                format!("完成 {count} 项 · {label}")
            } else {
                format!("完成 {count} 项，失败 {n} 项 · {}", failures.join(" | "))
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
        "上传 → 服务器（本机模拟）"
    } else {
        "下载 → 本机"
    }
}

#[derive(Default)]
struct Action {
    request: Option<Request>,
    focused: bool,
    copy: bool,
}

fn file_table(ui: &mut Ui<'_>, p: &mut Panel, width: f32) -> cpui::TableResponse {
    let color = ui.theme().accent;
    let entries = p.listing.as_ref().map_or(&[][..], |l| &l.entries[..]);
    let mut columns = vec![TableColumn::new("名称")];
    if width >= 350. {
        columns.push(TableColumn::new("大小").w(96));
    }
    ui.table(&columns, entries.len())
        .row_height(32)
        .h_fill()
        .selected(&mut p.cursor)
        .selection(&mut p.selected)
        .show(|row, i| {
            let entry = &entries[i];
            let name = display(&entry.name);
            row.tooltip(&name);
            row.cell(|ui| {
                let (icon, ink, suffix) = match entry.kind {
                    Kind::Directory => (IconName::Folder, color, "/"),
                    Kind::File => (IconName::File, ui.theme().foreground, ""),
                    Kind::Unsupported => (IconName::Warning, ui.theme().danger, " [不支持]"),
                };
                ui.row().w_fill().gap(7).items_center().children(|ui| {
                    ui.icon(icon).size(15).text_color(ink);
                    ui.text(format_args!("{name}{suffix}"))
                        .w_fill()
                        .truncate()
                        .text_color(ink);
                });
            });
            if columns.len() > 1 {
                if entry.kind == Kind::File {
                    row.text(format_args!("{} B", entry.size)).muted();
                } else {
                    row.text("—").muted();
                }
            }
        })
}

fn pane(
    ui: &mut Ui<'_>,
    p: &mut Panel,
    side: usize,
    active: bool,
    focus: bool,
    width: f32,
) -> Action {
    let mut action = Action::default();
    let mut focus_table = focus;
    let color = ui.theme().accent;
    let title = if side == 0 {
        "本机"
    } else {
        "服务器 · 本机模拟"
    };
    let edit = active && ui.shortcut_pressed(Shortcut::command('l'));
    let mut nav = None;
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
            if ui
                .button(if p.hidden {
                    "隐藏点文件"
                } else {
                    "显示点文件"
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
        ui.row().gap(4).children(|ui| {
            if ui
                .button("←")
                .outline()
                .small()
                .tooltip("后退")
                .disabled(blocked || p.back.is_empty())
                .clicked()
            {
                nav = Some((p.back.last().unwrap().clone(), Move::Back));
            }
            if ui
                .button("→")
                .outline()
                .small()
                .tooltip("前进")
                .disabled(blocked || p.forward.is_empty())
                .clicked()
            {
                nav = Some((p.forward.last().unwrap().clone(), Move::Forward));
            }
            if ui
                .button("上级")
                .icon(IconName::ArrowUp)
                .outline()
                .small()
                .disabled(blocked || p.path().parent().is_none())
                .clicked()
            {
                nav = Some((p.path().parent().unwrap().to_owned(), Move::Visit));
            }
            if ui
                .button("刷新")
                .icon(IconName::Refresh)
                .outline()
                .small()
                .disabled(blocked)
                .clicked()
            {
                nav = Some((p.path().to_owned(), Move::Refresh));
            }
        });
        ui.row().w_fill().gap(5).children(|ui| {
            let addr = ui
                .text_input(&mut p.address)
                .w_fill()
                .mono()
                .disabled(p.loading)
                .response();
            if edit && !p.loading {
                ui.focus(&addr);
                ui.select_text(&addr, 0..p.address.len());
            }
            if addr.focused() {
                action.focused = true;
            }
            let go = ui.button("跳转").outline().disabled(p.loading).clicked();
            if (addr.submitted() || go) && ui.input().preedit.is_empty() {
                action.request = p.submit();
                focus_table = action.request.is_some();
            } else if addr.focused() && ui.key_pressed(Key::Escape) && ui.input().preedit.is_empty()
            {
                p.revert();
                focus_table = true;
            }
        });
        let table = file_table(ui, p, width);
        let response = table.response();
        if response.focused() || response.clicked() {
            action.focused = true;
        }
        if let Some(i) = table.activated()
            && !blocked
            && let Some(entry) = p.listing.as_ref().and_then(|l| l.entries.get(i))
            && entry.kind == Kind::Directory
        {
            nav = Some((p.path().join(&entry.name), Move::Visit));
        }
        if response.focused() && ui.input().preedit.is_empty() {
            action.copy = ui.key_pressed(Key::F5);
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
                } else if ui.shortcut_pressed(Shortcut::command('h'))
                    || ui.shortcut_pressed(Shortcut::command('r'))
                {
                    hidden ^= ui.shortcut_pressed(Shortcut::command('h'));
                    nav = Some((p.path().to_owned(), Move::Refresh));
                } else if ui.shortcut_pressed(Shortcut::new(Key::Left).alt())
                    && let Some(path) = p.back.last()
                {
                    nav = Some((path.clone(), Move::Back));
                } else if ui.shortcut_pressed(Shortcut::new(Key::Right).alt())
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
        if p.loading {
            ui.text("正在读取…").muted();
        } else if let Some(err) = &p.error {
            let danger = ui.theme().danger;
            ui.text(err)
                .w_fill()
                .truncate()
                .text_color(danger)
                .tooltip(err);
        } else {
            ui.text(format_args!(
                "共 {} 项  ·  已选 {} 项",
                p.listing.as_ref().map_or(0, |l| l.entries.len()),
                p.selected.len()
            ))
            .muted();
        }
    });
    action
}

impl App for Browser {
    fn close_requested(&mut self, _: Window) -> bool {
        if self.copying {
            self.status = "正在复制，请等待完成后关闭".into();
        }
        !self.copying
    }

    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.drain(ui);
        let width = ui.window_size().0;
        let available = width - 152.;
        if !self.started {
            self.started = true;
            self.split = available / 2.;
            self.refresh(ui, 0);
            self.refresh(ui, 1);
        }
        if ui.take_key(Key::Tab) {
            self.focus = Some(1 - self.active);
        }
        let focus = self.focus.take();
        let active = self.active;
        let mut pressed = None;
        let mut hovered = None;
        let mut actions = [Action::default(), Action::default()];
        let enabled =
            [0, 1].map(|i| !self.copying && self.panels[i].check(&self.panels[1 - i]).is_ok());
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
                ui.spacer();
                ui.text("Ctrl+L  路径      Tab  切换      F5  复制")
                    .muted()
                    .text_sm();
            });
            ui.resizable(&mut self.split)
                .min(285)
                .min_rest(395)
                .first(|ui| {
                    *a = pane(ui, left, 0, active == 0, focus == Some(0), left_width);
                })
                .second(|ui| {
                    ui.row().fill().children(|ui| {
                        ui.column()
                            .w(110)
                            .h_fill()
                            .px(10)
                            .gap(14)
                            .justify_center()
                            .children(|ui| {
                                for (i, label) in ["上传 →", "← 下载"].iter().enumerate() {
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
                        *b = pane(
                            ui,
                            right,
                            1,
                            active == 1,
                            focus == Some(1),
                            available - left_width,
                        );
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
            let hint = match source.hint(dest) {
                Ok(path) => format!("{}  ·  {path}", direction(side)),
                Err(reason) => format!("{}  ·  {reason}", direction(side)),
            };
            ui.row()
                .w_fill()
                .p(10)
                .rounded_md()
                .bg_muted()
                .children(|ui| {
                    ui.text(&hint).w_fill().truncate().tooltip(&hint);
                });
            ui.text(&self.status)
                .w_fill()
                .truncate()
                .tooltip(&self.status)
                .text_sm();
        });
        for (side, action) in actions.into_iter().enumerate() {
            if action.focused {
                self.active = side;
            }
            if let Some(req) = action.request {
                self.load(ui, side, req);
            }
            if action.copy {
                pressed = Some(side);
            }
        }
        if let Some(side) = pressed {
            self.copy(ui, side);
        }
    }
}

#[cfg(test)]
mod tests;
