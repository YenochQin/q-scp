//! Shared desktop commands. CPUI maps "command" to Command on Apple and Ctrl elsewhere.
use cpui::{Shortcut, Ui};

#[cfg(target_os = "macos")]
mod apple;

pub const MAC: bool = cfg!(target_os = "macos");

pub fn fonts() -> [&'static str; 2] {
    if MAC {
        ["SF Pro", "PingFang SC"]
    } else if cfg!(windows) {
        ["Segoe UI", "Microsoft YaHei UI"]
    } else {
        ["Noto Sans", "Noto Sans CJK SC"]
    }
}

pub fn hint(wide: bool) -> &'static str {
    match (MAC, wide) {
        (true, true) => "⌘L  路径      ⌘⇧.  点文件      Tab  切换      F5  复制",
        (true, false) => "⌘L  路径   F5  复制",
        (false, true) => "Ctrl+L  路径      Tab  切换      F5  复制",
        (false, false) => "F5  复制",
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Command {
    Path,
    SelectAll,
    Refresh,
    Hidden,
    Upload,
    Download,
    Home,
    CloseTab,
}

const ITEMS: [(Command, &str); 8] = [
    (Command::Path, "编辑路径"),
    (Command::SelectAll, "全选文件"),
    (Command::Refresh, "刷新目录"),
    (Command::Hidden, "显示或隐藏点文件"),
    (Command::Upload, "上传所选项"),
    (Command::Download, "下载所选项"),
    (Command::Home, "服务器主页"),
    (Command::CloseTab, "关闭当前连接页"),
];

impl Command {
    pub fn shortcut(self) -> Option<Shortcut> {
        Some(match self {
            Self::Path => Shortcut::command('l'),
            Self::SelectAll => Shortcut::command('a'),
            Self::Refresh => Shortcut::command('r'),
            Self::Hidden if MAC => Shortcut::command('.').shift(),
            Self::Hidden => Shortcut::command('h'),
            Self::CloseTab => Shortcut::command('w'),
            Self::Home | Self::Upload | Self::Download => return None,
        })
    }
    pub fn pressed(self, ui: &Ui<'_>) -> bool {
        self.shortcut().is_some_and(|s| ui.shortcut_pressed(s))
    }
}

#[derive(Default)]
pub struct Menu {
    #[cfg(target_os = "macos")]
    native: Option<apple::NativeMenu>,
}

impl Menu {
    pub fn draw(&mut self, ui: &mut Ui<'_>, enabled: impl Fn(Command) -> bool) -> Option<Command> {
        #[cfg(target_os = "macos")]
        {
            if self.native.is_none() {
                self.native = apple::NativeMenu::install(ui.waker());
            }
            if let Some(menu) = &self.native {
                return menu.poll(enabled);
            }
        }
        let mut picked = None;
        let button = ui.button("菜单").small().ghost().response();
        ui.dropdown_menu(&button).children(|ui| {
            for (cmd, title) in ITEMS {
                if matches!(cmd, Command::Home | Command::Upload) {
                    ui.menu_separator();
                }
                let item = ui.menu_item(title).disabled(!enabled(cmd));
                let item = match cmd.shortcut() {
                    Some(key) => item.shortcut(key),
                    None => item,
                };
                if item.clicked() {
                    picked = Some(cmd);
                }
            }
        });
        picked
    }

    #[cfg(target_os = "macos")]
    pub fn suspend(&self) {
        if let Some(menu) = &self.native {
            menu.poll(|_| false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn desktop_bindings_leave_editing_and_system_shortcuts_alone() {
        let hidden = Command::Hidden.shortcut().unwrap();
        assert_eq!(hidden.mods.cmd, MAC);
        assert_eq!(hidden.mods.ctrl, !MAC);
        assert_eq!(hidden.mods.shift, MAC);
        assert_eq!(hidden.key, cpui::KeyCode::Char(if MAC { '.' } else { 'h' }));
        assert_eq!(Command::CloseTab.shortcut(), Some(Shortcut::command('w')));
        assert_eq!(Command::SelectAll.shortcut(), Some(Shortcut::command('a')));
        for (cmd, _) in ITEMS {
            assert_ne!(cmd.shortcut(), Some(Shortcut::command('q')));
        }
        assert!(Command::Upload.shortcut().is_none() && Command::Download.shortcut().is_none());
        let stack = crate::profiles::fonts("Custom Sans");
        for (spec, expected) in stack.ui.iter().zip(["Custom Sans", fonts()[0], fonts()[1]]) {
            assert!(matches!(spec,cpui::FontSpec::Name(name) if name==expected));
        }
    }
}
