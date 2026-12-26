//! Non-interactive startup checks. No SSH configuration, keys or hosts are read.
pub use crate::platform::{DISPLAY_HINT, display_available};
pub const SSH_HINT: &str =
    "未找到 ssh。请安装系统 OpenSSH 客户端（openssh）并检查 PATH。本机浏览仍可用。";
pub fn check() -> bool {
    let ssh = crate::platform::ssh_program().is_some();
    println!(
        "q-scp {} · {} {}",
        env!("CARGO_PKG_VERSION"),
        crate::platform::SYSTEM,
        std::env::consts::ARCH
    );
    println!(
        "{}",
        if ssh {
            if crate::platform::require_transfer().is_ok() {
                "ssh 可用（远端浏览和传输）"
            } else {
                "ssh 可用（当前仅支持浏览）"
            }
        } else {
            SSH_HINT
        }
    );
    println!(
        "{}",
        if display_available() {
            "图形环境预检通过，窗口启动时验证桌面服务"
        } else {
            DISPLAY_HINT
        }
    );
    println!("本次检查未连接服务器，也未验证认证或图形服务。");
    ssh
}
