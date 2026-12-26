//! Non-interactive startup checks. No SSH configuration, keys or hosts are read.
use std::{env, ffi::OsStr};

pub const SSH_HINT: &str = "未找到可执行的 ssh。请安装 OpenSSH 客户端（Arch/CachyOS 软件包 openssh）并检查 PATH。本机浏览仍可用。";
pub const RSYNC_HINT: &str =
    "未找到本机 rsync。可继续使用 SFTP，或安装 rsync 3.2.3 及以上版本后重试。";
pub const DISPLAY_HINT: &str = "未检测到图形会话。请在 Wayland 或 X11 桌面中启动 q-scp。";

fn executable(path: &OsStr, name: &str) -> bool {
    env::split_paths(path)
        .filter(|p| p.is_absolute())
        .any(|dir| {
            let file = dir.join(name);
            file.is_file() && rustix::fs::access(&file, rustix::fs::Access::EXEC_OK).is_ok()
        })
}

pub fn available(name: &str) -> bool {
    env::var_os("PATH").is_some_and(|p| executable(&p, name))
}

pub fn display_available() -> bool {
    ["WAYLAND_DISPLAY", "WAYLAND_SOCKET", "DISPLAY"]
        .iter()
        .any(|k| env::var_os(k).is_some_and(|v| !v.is_empty()))
}

pub fn check() -> bool {
    let ssh = available("ssh");
    println!(
        "q-scp {} · Linux {}",
        env!("CARGO_PKG_VERSION"),
        env::consts::ARCH
    );
    println!(
        "{}",
        if ssh {
            "ssh 可用（远端浏览和传输）"
        } else {
            SSH_HINT
        }
    );
    println!(
        "{}",
        if available("rsync") {
            "rsync 已找到（可选，版本与远端能力在传输前检查）"
        } else {
            RSYNC_HINT
        }
    );
    println!(
        "{}",
        if display_available() {
            "已检测到图形会话环境变量"
        } else {
            DISPLAY_HINT
        }
    );
    println!("本次检查未连接服务器，也未验证认证或图形服务。");
    ssh
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};
    #[test]
    fn path_check_requires_an_executable_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().as_os_str();
        let file = d.path().join("ssh");
        fs::write(&file, "test").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(!executable(p, "ssh"));
        fs::set_permissions(&file, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(executable(p, "ssh"));
        assert!(!executable(p, "rsync"));
        fs::create_dir(d.path().join("rsync")).unwrap();
        assert!(!executable(p, "rsync"));
    }
}
