//! CPUI 0.4.3 reads CLIPBOARD via X11 even for native Wayland windows.
//! KWin may only publish the current selection when an XWayland window
//! receives focus. Keep the window and clipboard on the same display.
use std::{env, io, os::unix::process::CommandExt, process::Command};

pub fn align_window_and_clipboard() -> io::Result<()> {
    if env::var_os("WAYLAND_SOCKET").is_some()
        || env::var_os("WAYLAND_DISPLAY").is_none_or(|s| s.is_empty())
        || !env::var("DISPLAY").is_ok_and(|s| s.starts_with(':'))
        || x11rb::connect(None).is_err()
    {
        return Ok(());
    }
    // winit selects Wayland first. Re-exec before starting workers or opening
    // state, without modifying the environment of the running process.
    Err(Command::new("/proc/self/exe")
        .args(env::args_os().skip(1))
        .env_remove("WAYLAND_DISPLAY")
        .exec())
}
