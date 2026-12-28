//! CPUI hit testing is performed on visible rows before the containing table.
//! An invalid row must consume the drop too, or it falls through to blank space.
use super::Action;
use crate::{
    directory::{Kind, display},
    panel::{Endpoint, Panel, Selection},
};
use cpui::{Response, Ui};

#[derive(Clone, Copy)]
pub struct Origin {
    pub side: usize,
    pub row: usize,
}

#[derive(Clone, Copy)]
pub enum Zone {
    Current,
    Row(usize),
    Invalid,
}

pub fn target(ui: &mut Ui<'_>, response: &Response, zone: Zone, action: &mut Action) -> bool {
    if action.hover.is_some() {
        return false;
    }
    let mut area = ui.drop_target::<Origin>(response);
    if !area.hovered() {
        return false;
    }
    action.hover = Some(zone);
    action.released = area.drop().is_some();
    true
}

pub struct Drag {
    pub source: usize,
    pub caption: String,
    rows: Vec<usize>,
    versions: [u64; 2],
    generation: Option<u64>,
    initial: Result<(), &'static str>,
}

fn generation(p: &Panel) -> Option<u64> {
    if let Endpoint::Remote(id) = p.endpoint {
        Some(id)
    } else {
        None
    }
}

impl Drag {
    pub fn invalidate(&mut self) {
        self.initial = Err(tr!(
            "窗口尺寸或显示比例已变化，请重新拖动",
            "Window size or scale changed. Drag again."
        ));
    }

    pub fn start_pair(panels: [&Panel; 2], at: Origin) -> Self {
        let p = &panels[at.side];
        let rows = if p.selected.contains(&at.row) {
            p.selected.iter().copied().collect()
        } else {
            vec![at.row]
        };
        let first = display(&p.listing.as_ref().unwrap().entries[at.row].name);
        let caption = if rows.len() > 1 {
            trf!("{first} 等 {} 项", "{first} · {} selected", rows.len())
        } else {
            first
        };
        Self {
            caption,
            source: at.side,
            rows,
            versions: panels.map(Panel::sequence),
            generation: generation(panels[1]),
            initial: panels[0].check_paths(panels[1]),
        }
    }

    pub fn destination(
        &self,
        panels: [&Panel; 2],
        actions: [&Action; 2],
    ) -> Result<Option<usize>, &'static str> {
        self.initial?;
        if self.generation != generation(panels[1]) || self.versions != panels.map(Panel::sequence)
        {
            return Err(tr!(
                "目录或连接已变化，请重新拖动",
                "Directory or connection changed. Drag again."
            ));
        }
        let side = 1 - self.source;
        panels[self.source].check_paths(panels[side])?;
        if actions[self.source].hover.is_some() {
            return Err(tr!("不能投放到同一栏", "Drop in the opposite pane"));
        }
        match actions[side].hover {
            Some(Zone::Current) => Ok(None),
            Some(Zone::Row(i))
                if panels[side].listing.as_ref().unwrap().entries[i].kind == Kind::Directory =>
            {
                Ok(Some(i))
            }
            Some(Zone::Row(_)) => Err(tr!(
                "只能投放到真实目录，不能投放到文件或链接",
                "Drop on a directory, not a file or link"
            )),
            _ => Err(tr!(
                "请拖到对侧空白处、地址栏或目录",
                "Drop on empty space, the address bar or a directory in the other pane"
            )),
        }
    }

    pub fn hint(&self, panels: [&Panel; 2], actions: [&Action; 2]) -> String {
        let child = match self.destination(panels, actions) {
            Ok(d) => d,
            Err(e) => return e.into(),
        };
        let dst = panels[1 - self.source];
        let src = panels[self.source].listing.as_ref().unwrap();
        let path = dst.space().join(
            &Selection::parent(dst, child),
            &src.entries[self.rows[0]].name,
        );
        let verb = if self.source == 0 {
            tr!("上传 →", "Upload →")
        } else {
            tr!("← 下载", "← Download")
        };
        trf!(
            "{verb} {} 项 · {}",
            "{verb} {} selected · {}",
            self.rows.len(),
            display(path.as_os_str())
        )
    }

    pub fn finish(
        self,
        panels: &[Panel; 2],
        actions: &[Action; 2],
    ) -> Result<Selection, &'static str> {
        let child = self.destination(panels.each_ref(), actions.each_ref())?;
        Ok(Selection {
            source: self.source,
            rows: self.rows,
            child,
        })
    }
}
