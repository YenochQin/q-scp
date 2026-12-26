//! Controlled subprocess boundary. Neither filenames nor directory arguments are
//! inserted into remote shell code. Only fixed probes and rsync's server run.
use super::{
    Control,
    io::{Side, rpc},
};
use crate::remote::{Identity, Target};
use rustix::process::{Pid, Signal, kill_process_group};
use std::{
    collections::HashSet,
    ffi::{OsStr, OsString},
    io::{Error, ErrorKind, Result},
    os::unix::ffi::OsStrExt,
    path::Path,
    process::Stdio,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Command,
    runtime::Handle,
    time::timeout,
};

pub const MAX_FILES: usize = 10_000;
const PROBE: &str = r#"sh -c 'export LC_ALL=C
command -v rsync >/dev/null 2>&1 || exit 69
IFS= read -r dir || exit 70
cd -P "$dir" || exit 70
pwd -P && stat -Lc "%s %Y %u %g" . || exit 70
rsync --version'"#;

#[derive(Default, Debug)]
pub struct Stats {
    pub literal: u64,
    pub matched: u64,
    pub wire: u64,
    // Only exact, unescaped, unchanged receiver copies qualify. Other names
    // still transfer normally and go through the same checked commit.
    pub identical: HashSet<OsString>,
}

fn number(line: &str, label: &str) -> Option<u64> {
    line.strip_prefix(label)?
        .split_whitespace()
        .next()?
        .replace(',', "")
        .parse()
        .ok()
}
impl Stats {
    fn parse(output: &[u8]) -> Self {
        let mut stats = Self::default();
        for raw in output.split(|b| matches!(b, b'\r' | b'\n')) {
            let Ok(line) = std::str::from_utf8(raw) else {
                continue;
            };
            if let Some(v) = number(line, "Literal data:") {
                stats.literal = v;
            }
            if let Some(v) = number(line, "Matched data:") {
                stats.matched = v;
            }
            if let Some(v) =
                number(line, "Total bytes sent:").or_else(|| number(line, "Total bytes received:"))
            {
                stats.wire = stats.wire.saturating_add(v);
            }
            if let Some(name) = line.strip_prefix("Qcf         |")
                && !name.contains('\\')
            {
                stats.identical.insert(name.into());
            }
        }
        stats
    }
}

fn compatible(first: &[u8]) -> bool {
    let Ok(line) = std::str::from_utf8(first) else {
        return false;
    };
    let mut words = line.split_ascii_whitespace();
    if words.next() != Some("rsync") || words.next() != Some("version") {
        return false;
    }
    let Some(version) = words.next() else {
        return false;
    };
    let mut parts = version.split('-').next().unwrap_or_default().split('.');
    let mut version = [0u32; 3];
    for field in &mut version {
        let Some(number) = parts.next().and_then(|v| v.parse().ok()) else {
            return false;
        };
        *field = number;
    }
    version >= [3, 2, 3]
}

async fn drain(
    mut reader: impl AsyncRead + Unpin,
    keep: usize,
    progress: Option<Arc<Control>>,
) -> Result<Vec<u8>> {
    let mut block = [0; 8192];
    let mut bytes = Vec::new();
    loop {
        let n = reader.read(&mut block).await?;
        if n == 0 {
            return Ok(bytes);
        }
        if let Some(control) = &progress {
            for part in block[..n].split(|b| matches!(b, b'\r' | b'\n')) {
                let Ok(text) = std::str::from_utf8(part) else {
                    continue;
                };
                let mut fields = text.split_whitespace();
                let Some(raw) = fields.next() else {
                    continue;
                };
                if fields.next().is_some_and(|v| v.ends_with('%'))
                    && let Ok(done) = raw.replace(',', "").parse::<u64>()
                {
                    let mut p = control.progress.lock().unwrap();
                    if p.total.is_some_and(|n| done <= n) {
                        p.estimated = Some(done);
                    }
                }
            }
        }
        bytes.extend_from_slice(&block[..n.min(keep.saturating_sub(bytes.len()))]);
    }
}

fn run(mut cmd: Command, input: Vec<u8>, control: &Arc<Control>, probe: bool) -> Result<Vec<u8>> {
    if control.cancelled.load(Ordering::Relaxed) {
        return Err(Error::new(ErrorKind::Interrupted, "已取消"));
    }
    // Each invocation has a private process group, including its rsync-spawned ssh.
    // Ignore inherited rsync overrides such as RSYNC_RSH and RSYNC_OLD_ARGS.
    for (key, _) in std::env::vars_os() {
        if key.as_bytes().starts_with(b"RSYNC_") {
            cmd.env_remove(key);
        }
    }
    // The pinned local directory may be user-controlled. Do not search it
    // for executable programs via an empty or relative PATH component.
    let path = std::env::var_os("PATH").unwrap_or_default();
    let absolute = std::env::join_paths(std::env::split_paths(&path).filter(|p| p.is_absolute()))
        .map_err(Error::other)?;
    if absolute.is_empty() {
        return Err(Error::other("找不到可信的程序搜索目录"));
    }
    cmd.env("PATH", absolute)
        .env("LC_ALL", "C")
        .env("SSH_ASKPASS_REQUIRE", "never")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    Handle::current().block_on(async move {
        let mut child = cmd
            .spawn()
            .map_err(|e| Error::new(e.kind(), "无法启动本机 rsync 或 SSH"))?;
        let pid = Pid::from_raw(child.id().unwrap() as i32).unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let output = child.stdout.take().unwrap();
        let errors = child.stderr.take().unwrap();
        let write = tokio::spawn(async move { stdin.write_all(&input).await });
        let stdout = tokio::spawn(drain(
            output,
            if probe { 65536 } else { 12 * 1024 * 1024 },
            (!probe).then(|| control.clone()),
        ));
        let stderr = tokio::spawn(drain(errors, 0, None));
        let stop = async {
            while !control.cancelled.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
        };
        let status = tokio::select! {
            result=child.wait()=>Some(result?),
            _=stop=>None,
            _=tokio::time::sleep(Duration::from_secs(12)),if probe=>None,
        };
        if status.is_none() {
            let _ = kill_process_group(pid, Signal::TERM);
            if timeout(Duration::from_millis(700), child.wait())
                .await
                .is_err()
            {
                let _ = kill_process_group(pid, Signal::KILL);
                let _ = child.wait().await;
            }
        }
        let io = async { tokio::join!(write, stdout, stderr) };
        let (sent, out, err) = timeout(Duration::from_secs(2), io)
            .await
            .map_err(|_| Error::other("rsync 管道未关闭"))?;
        let Some(status) = status else {
            return Err(if control.cancelled.load(Ordering::Relaxed) {
                Error::new(ErrorKind::Interrupted, "已取消 rsync")
            } else {
                Error::new(ErrorKind::TimedOut, "rsync 探测超时")
            });
        };
        if !status.success() {
            let msg = match status.code() {
                Some(69) => "远端缺少 rsync",
                Some(70) => "无法确认远端目录映射",
                Some(23) => "rsync 部分传输失败",
                Some(24) => "rsync 源项目消失",
                Some(20) | None => "rsync 已中断",
                Some(30) => "rsync 传输超时",
                _ if probe => "远端命令被拒绝或 rsync 探测失败",
                _ => "rsync 执行失败",
            };
            return Err(Error::other(format!("{msg} ({status})")));
        }
        sent.map_err(Error::other)??;
        err.map_err(Error::other)??;
        out.map_err(Error::other)?
    })
}

fn shell_args(target: &Target) -> Result<String> {
    target.validate().map_err(|e| Error::other(e.message()))?;
    let cmd = target.transport();
    let mut shell = String::from("ssh");
    for arg in cmd.as_std().get_args() {
        let s = arg
            .to_str()
            .ok_or_else(|| Error::other("SSH 参数编码不兼容"))?;
        if !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./=".contains(&b))
        {
            return Err(Error::other("SSH 参数不能无损传递给 rsync"));
        }
        shell.push(' ');
        shell.push_str(s);
    }
    Ok(shell)
}

pub(super) fn check_path(dir: &Path) -> Result<()> {
    if !dir.is_absolute()
        || dir
            .as_os_str()
            .as_bytes()
            .iter()
            .any(|b| b"\r\n\0*?[]\\".contains(b))
    {
        return Err(Error::other("远端父路径可能被 rsync 展开，请用 SFTP"));
    }
    Ok(())
}

pub(super) fn local(identity: &Identity, control: &Arc<Control>) -> Result<()> {
    let target = &identity.target;
    shell_args(target)?;
    // Match blocks can differentiate SSH subsystem and command sessions.
    let config = |subsystem: bool| -> Result<Vec<Vec<u8>>> {
        let cmd = if subsystem {
            target.command(true)
        } else {
            let mut cmd = target.transport();
            cmd.args(["-G", "--", &target.host, "rsync", "--server"]);
            cmd
        };
        let dump = run(cmd, Vec::new(), control, true)?;
        Ok(dump
            .split(|&c| c == b'\n')
            .filter(|line| {
                let key = line.split(|&c| c == b' ').next().unwrap_or_default();
                matches!(
                    key,
                    b"user"
                        | b"hostname"
                        | b"port"
                        | b"proxycommand"
                        | b"proxyjump"
                        | b"hostkeyalias"
                        | b"identityfile"
                        | b"identityagent"
                        | b"certificatefile"
                        | b"userknownhostsfile"
                        | b"globalknownhostsfile"
                )
            })
            .map(<[u8]>::to_vec)
            .collect())
    };
    let subsystem = config(true)?;
    if subsystem.is_empty() || subsystem != config(false)? {
        return Err(Error::other("SSH 命令与 SFTP 生效配置不一致"));
    }

    let mut cmd = Command::new("rsync");
    cmd.arg("--version");
    let version = run(cmd, Vec::new(), control, true)?;
    if !compatible(version.split(|b| *b == b'\n').next().unwrap_or_default()) {
        return Err(Error::other("需要本机 rsync 3.2.3 或以上"));
    }
    Ok(())
}

pub(super) fn verify(
    target: &Target,
    remote: Side<'_>,
    dir: &Path,
    control: &Arc<Control>,
) -> Result<()> {
    check_path(dir)?;
    let Side::Remote(sftp) = remote else {
        unreachable!()
    };
    let mut fs = sftp.fs();
    let canonical = rpc(fs.canonicalize(dir))?;
    let attrs = rpc(fs.symlink_metadata(dir))?;
    let (Some(size), Some(time), Some(uid), Some(gid)) =
        (attrs.len(), attrs.modified(), attrs.uid(), attrs.gid())
    else {
        return Err(Error::other("SFTP 目录属性不足，无法核对映射"));
    };
    let mut cmd = target.transport();
    cmd.args(["--", &target.host, PROBE]);
    let mut input = dir.as_os_str().as_bytes().to_vec();
    input.push(b'\n');
    let out = run(cmd, input, control, true)?;
    let mut lines = out.split(|b| *b == b'\n');
    let expected = format!("{size} {} {uid} {gid}", time.into_raw());
    if canonical != dir
        || lines.next() != Some(canonical.as_os_str().as_bytes())
        || lines.next() != Some(expected.as_bytes())
    {
        return Err(Error::other("SSH 与 SFTP 目录路径或属性不一致"));
    }
    if !compatible(lines.next().unwrap_or_default()) {
        return Err(Error::other("需要远端 rsync 3.2.3 或以上"));
    }
    Ok(())
}

fn endpoint(target: &Target, dir: &Path) -> OsString {
    let (user, host) = target
        .host
        .split_once('@')
        .map_or((None, target.host.as_str()), |(u, h)| (Some(u), h));
    let mut out = OsString::new();
    if let Some(u) = user {
        out.push(u);
        out.push("@");
    }
    if host.contains(':') {
        out.push(format!("[{host}]"));
    } else {
        out.push(host);
    }
    out.push(":");
    out.push(dir);
    if dir != Path::new("/") {
        out.push("/");
    }
    out
}

pub(super) fn transfer<'a>(
    target: &Target,
    upload: bool,
    local: &Path,
    remote: &Path,
    names: impl Iterator<Item = &'a OsStr>,
    basis: bool,
    control: &Arc<Control>,
) -> Result<Stats> {
    check_path(remote)?;
    let mut list = Vec::new();
    for n in names {
        if !crate::remote::child_name(Path::new(n))? {
            return Err(Error::other("无效的 rsync 文件名"));
        }
        // Without ./ rsync treats leading # and ; as file-list comments.
        list.extend_from_slice(b"./");
        list.extend_from_slice(n.as_bytes());
        list.push(0);
    }
    if list.is_empty() {
        return Err(Error::other("空 rsync 文件清单"));
    }
    let mut cmd = Command::new("rsync");
    cmd.current_dir(local).args([
        "--info=progress2",
        "--outbuf=L",
        "-s",
        "--checksum",
        "--no-whole-file",
        "--files-from=-",
        "--from0",
        "--no-recursive",
        "--no-dirs",
        "--no-relative",
        "--no-links",
        "--no-devices",
        "--no-specials",
        "--times",
        "--perms",
        "--chmod=Fug-s,Fo-t",
        "--fsync",
        "--timeout=30",
        "-ii",
        "--stats",
        "--out-format=Q%i|%n",
    ]);
    if basis {
        cmd.arg("--copy-dest=..");
    }
    cmd.arg("-e").arg(shell_args(target)?).arg("--");
    let remote = endpoint(target, remote);
    if upload {
        cmd.arg("./").arg(remote);
    } else {
        cmd.arg(remote).arg("./");
    }
    run(cmd, list, control, false).map(|out| Stats::parse(&out))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_literal_parent_and_validated_ssh_options() {
        for p in [
            "relative",
            "/wild*",
            "/test?",
            "/a[b]",
            "/line\nbreak",
            "/back\\slash",
        ] {
            assert!(check_path(Path::new(p)).is_err());
        }
        assert!(check_path(Path::new("/中文 a'b;$(false)")).is_ok());
        let mut target = Target {
            host: "user@2001:db8::1".into(),
            port: "2222".into(),
            ..Default::default()
        };
        assert_eq!(
            endpoint(&target, Path::new("/one dir")),
            OsStr::new("user@[2001:db8::1]:/one dir/")
        );
        let shell = shell_args(&target).unwrap();
        for arg in [
            "-oBatchMode=yes",
            "-oStrictHostKeyChecking=yes",
            "-oControlPath=none",
            "-oUpdateHostKeys=no",
            "-p 2222",
        ] {
            assert!(shell.contains(arg));
        }
        target.port = "22 -oExtra".into();
        assert!(shell_args(&target).is_err());
        assert!(!compatible(b"rsync version 3.2.2 protocol version 31"));
        assert!(compatible(b"rsync version 3.2.3 protocol version 31"));
    }
}
