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
        (true, true) => tr!(
            "⌘L  路径      ⌘⇧.  点文件      Tab  切换      F5  复制",
            "⌘L  Path      ⌘⇧.  Hidden      Tab  Switch      F5  Copy"
        ),
        (true, false) => tr!("⌘L  路径   F5  复制", "⌘L  Path   F5  Copy"),
        (false, true) => tr!(
            "Ctrl+L  路径      Tab  切换      F5  复制",
            "Ctrl+L  Path      Tab  Switch      F5  Copy"
        ),
        (false, false) => tr!("F5  复制", "F5  Copy"),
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

fn items() -> [(Command, &'static str); 8] {
    [
        (Command::Path, tr!("编辑路径", "Edit path")),
        (Command::SelectAll, tr!("全选文件", "Select all files")),
        (Command::Refresh, tr!("刷新目录", "Refresh")),
        (
            Command::Hidden,
            tr!("显示或隐藏点文件", "Toggle hidden files"),
        ),
        (Command::Upload, tr!("上传所选项", "Upload selection")),
        (Command::Download, tr!("下载所选项", "Download selection")),
        (Command::Home, tr!("服务器主页", "Server home")),
        (
            Command::CloseTab,
            tr!("关闭当前连接页", "Close current tab"),
        ),
    ]
}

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
        let button = ui.button(tr!("菜单", "Menu")).small().ghost().response();
        ui.dropdown_menu(&button).children(|ui| {
            for (cmd, title) in items() {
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
        for (cmd, _) in items() {
            assert_ne!(cmd.shortcut(), Some(Shortcut::command('q')));
        }
        assert!(Command::Upload.shortcut().is_none() && Command::Download.shortcut().is_none());
        let stack = crate::profiles::fonts("Custom Sans");
        for (spec, expected) in stack.ui.iter().zip(["Custom Sans", fonts()[0], fonts()[1]]) {
            assert!(matches!(spec,cpui::FontSpec::Name(name) if name==expected));
        }
    }
}
