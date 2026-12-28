use std::{env, ffi::OsStr, path::PathBuf};
use tokio::process::Command;

#[cfg(target_os = "linux")]
pub const SYSTEM: &str = "Linux";
#[cfg(target_os = "macos")]
pub const SYSTEM: &str = "macOS";
#[cfg(windows)]
pub const SYSTEM: &str = "Windows";

#[cfg(target_os = "linux")]
pub const DISPLAY_HINT: &str = "未检测到图形会话。请在 Wayland 或 X11 桌面中启动 q-scp。";
#[cfg(not(target_os = "linux"))]
pub const DISPLAY_HINT: &str = "请在桌面会话中启动 q-scp。";

pub fn display_available() -> bool {
    // Only Linux has a useful environment preflight. Other backends decide at window creation.
    !cfg!(target_os = "linux")
        || ["WAYLAND_DISPLAY", "WAYLAND_SOCKET", "DISPLAY"]
            .iter()
            .any(|k| env::var_os(k).is_some_and(|v| !v.is_empty()))
}

fn absolute_var(key: &str) -> Option<PathBuf> {
    env::var_os(key)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

pub fn local_home() -> std::io::Result<PathBuf> {
    #[cfg(unix)]
    {
        Ok(env::home_dir().unwrap_or_else(|| "/".into()))
    }
    #[cfg(windows)]
    {
        env::home_dir().ok_or_else(|| {
            std::io::Error::other(tr!(
                "找不到本机用户目录",
                "Cannot find the local home directory"
            ))
        })
    }
}

pub fn ssh_dir() -> Option<PathBuf> {
    env::home_dir().map(|dir| dir.join(".ssh"))
}
pub fn legacy_config(dir: &std::path::Path) -> Option<PathBuf> {
    if !cfg!(target_os = "macos") || absolute_var("XDG_CONFIG_HOME").is_some() {
        return None;
    }
    let home = env::home_dir()?;
    (dir == home.join("Library/Application Support/q-scp/config"))
        .then(|| home.join(".config/q-scp"))
}

pub fn config_dir() -> Option<PathBuf> {
    #[cfg(unix)]
    if let Some(dir) = absolute_var("XDG_CONFIG_HOME") {
        return Some(dir.join("q-scp"));
    }
    #[cfg(target_os = "linux")]
    {
        env::home_dir().map(|h| h.join(".config/q-scp"))
    }
    #[cfg(target_os = "macos")]
    {
        env::home_dir().map(|h| h.join("Library/Application Support/q-scp/config"))
    }
    #[cfg(windows)]
    {
        absolute_var("APPDATA").map(|d| d.join("q-scp"))
    }
}
pub fn state_dir() -> Option<PathBuf> {
    #[cfg(unix)]
    if let Some(dir) = absolute_var("XDG_STATE_HOME") {
        return Some(dir.join("q-scp"));
    }
    #[cfg(target_os = "linux")]
    {
        env::home_dir().map(|h| h.join(".local/state/q-scp"))
    }
    #[cfg(target_os = "macos")]
    {
        env::home_dir().map(|h| h.join("Library/Application Support/q-scp/state"))
    }
    #[cfg(windows)]
    {
        absolute_var("LOCALAPPDATA").map(|d| d.join("q-scp"))
    }
}

fn executable(path: &OsStr, name: &str) -> Option<PathBuf> {
    env::split_paths(path)
        .filter(|p| p.is_absolute())
        .map(|dir| dir.join(name))
        .find(|file| {
            #[cfg(unix)]
            {
                file.is_file() && rustix::fs::access(file, rustix::fs::Access::EXEC_OK).is_ok()
            }
            #[cfg(windows)]
            {
                file.is_file()
            }
        })
}

pub fn ssh_program() -> Option<PathBuf> {
    let path = env::var_os("PATH").unwrap_or_default();
    #[cfg(target_os = "linux")]
    {
        executable(&path, "ssh")
    }
    #[cfg(target_os = "macos")]
    {
        executable(&path, "ssh").or_else(|| executable(OsStr::new("/usr/bin"), "ssh"))
    }
    #[cfg(windows)]
    {
        absolute_var("SystemRoot")
            .map(|d| d.join("System32/OpenSSH/ssh.exe"))
            .filter(|p| p.is_file())
            .or_else(|| executable(&path, "ssh.exe"))
    }
}
pub fn ssh_command() -> Option<Command> {
    let mut command = Command::new(ssh_program()?);
    command.kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    Some(command)
}
pub fn agent_missing(setting: Option<&str>) -> bool {
    // Named pipes are not Unix sockets.
    if cfg!(windows) {
        return false;
    }
    let agent = match setting {
        Some("none") => None,
        None | Some("SSH_AUTH_SOCK") => env::var_os("SSH_AUTH_SOCK").map(PathBuf::from),
        Some(path) => Some(PathBuf::from(path)),
    };
    agent.is_some_and(|p| p.is_absolute() && !p.exists())
}

pub async fn reap(child: &mut tokio::process::Child) {
    use tokio::time::{Duration, timeout};
    if timeout(Duration::from_millis(500), child.wait())
        .await
        .is_err()
    {
        let _ = child.kill().await;
    }
}

#[cfg(all(test, unix))]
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
        assert!(executable(p, "ssh").is_none());
        fs::set_permissions(&file, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(executable(p, "ssh").is_some());
        assert!(executable(p, "folder").is_none());
        fs::create_dir(d.path().join("folder")).unwrap();
        assert!(executable(p, "folder").is_none());
    }
}
