//! Both browsing and file transfer request only the SSH SFTP subsystem.
use std::{io, process::Stdio, time::Duration};
use tokio::{
    io::AsyncReadExt,
    process::{ChildStderr, Command},
    time::timeout,
};

#[derive(serde::Serialize, serde::Deserialize, Clone, Default, PartialEq, Eq, Hash)]
pub struct Target {
    pub host: String,
    #[serde(default)]
    pub port: String,
    #[cfg(test)]
    #[serde(skip)]
    pub config: Option<std::path::PathBuf>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, PartialEq, Eq, Hash)]
pub struct Identity {
    pub target: Target,
    pub address: String,
}

pub struct Config {
    pub identity: Identity,
    proxy: bool,
    missing_agent: bool,
}

#[derive(Debug, PartialEq, Eq, Copy, Clone)]
pub enum Failure {
    InvalidTarget,
    Config,
    Missing,
    UnknownKey,
    ChangedKey,
    Agent,
    Authentication,
    Jump,
    Timeout,
    Subsystem,
    Network,
    Disconnected,
}

impl Failure {
    pub fn message(self) -> &'static str {
        match self {
            Self::InvalidTarget => tr!(
                "请输入 SSH 别名或 用户@主机，端口留空或填 1–65535",
                "Enter an SSH alias or user@host. Leave the port blank or enter 1–65535."
            ),
            Self::Config => tr!(
                "无法解析 SSH 配置，请检查别名及 OpenSSH 配置",
                "Cannot resolve SSH settings. Check the alias and OpenSSH configuration."
            ),
            Self::Missing => {
                if crate::language::Language::current() == crate::language::Language::English {
                    "Install OpenSSH and check PATH. Local browsing is still available."
                } else {
                    crate::dependencies::SSH_HINT
                }
            }
            Self::UnknownKey => tr!(
                "主机尚未受信任。请独立核对指纹，登记到 known_hosts 后重试",
                "Unknown host. Verify the fingerprint independently and add it to known_hosts before retrying."
            ),
            Self::ChangedKey => tr!(
                "主机密钥已变化，已阻止连接。请联系管理员核对指纹",
                "Host key changed. Connection blocked. Verify the fingerprint with your administrator."
            ),
            Self::Agent => tr!(
                "SSH Agent 不可用或签名失败，请检查 Agent 和已加载的公钥",
                "SSH agent unavailable or signing failed. Check the agent and loaded keys."
            ),
            Self::Authentication => {
                tr!(
                    "非交互认证失败，请检查用户、公钥和 Agent。暂不支持密码或验证码",
                    "Authentication failed. Check the user, key and agent. Passwords and codes are unsupported."
                )
            }
            Self::Jump => tr!(
                "跳板机或代理通道失败，请检查 SSH 跳板配置与认证",
                "Jump host or proxy failed. Check SSH settings and authentication."
            ),
            Self::Timeout => tr!(
                "SSH 或目录请求超时，请检查网络并重连",
                "SSH or directory request timed out. Check your network and reconnect."
            ),
            Self::Subsystem => tr!(
                "SFTP 子系统不可用，请确认服务已启用且允许访问起始目录",
                "SFTP unavailable. Check that it is enabled and the starting directory is accessible."
            ),
            Self::Network => tr!(
                "无法连接，请检查网络、主机名和端口",
                "Connection failed. Check the network, hostname and port."
            ),
            Self::Disconnected => tr!(
                "SSH 连接中断，请重连后重新读取目录",
                "SSH disconnected. Reconnect to reload the directory."
            ),
        }
    }
}

impl Target {
    pub fn validate(&self) -> Result<(), Failure> {
        let (user, host) = self
            .host
            .split_once('@')
            .map_or((None, self.host.as_str()), |(u, h)| (Some(u), h));
        let valid = |v: &str| {
            !v.is_empty()
                && !v.starts_with('-')
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        };
        if user.is_some_and(|u| !valid(u))
            || !(valid(host) || host.parse::<std::net::Ipv6Addr>().is_ok())
            || (!self.port.is_empty()
                && (!self.port.bytes().all(|b| b.is_ascii_digit())
                    || self.port.parse::<u16>().unwrap_or(0) == 0))
        {
            return Err(Failure::InvalidTarget);
        }
        Ok(())
    }

    pub fn command(&self, describe: bool) -> Result<Command, Failure> {
        let mut cmd = crate::platform::ssh_command().ok_or(Failure::Missing)?;
        cmd.env("LC_ALL", "C")
            .env("SSH_ASKPASS_REQUIRE", "never")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(test)]
        if let Some(file) = &self.config {
            cmd.arg("-F").arg(file);
        }

        cmd.args([
            "-T",
            "-a",
            "-x",
            "-oBatchMode=yes",
            "-oLogLevel=ERROR",
            "-oStrictHostKeyChecking=yes",
            "-oUpdateHostKeys=no",
            "-oVerifyHostKeyDNS=no",
            "-oControlPath=none",
            "-oControlMaster=no",
            "-oClearAllForwardings=yes",
            "-oPermitLocalCommand=no",
            "-oRemoteCommand=none",
            "-oForkAfterAuthentication=no",
            "-oConnectTimeout=12",
            "-oServerAliveInterval=10",
            "-oServerAliveCountMax=2",
        ]);
        if !self.port.is_empty() {
            cmd.arg("-p").arg(&self.port);
        }
        if describe {
            cmd.arg("-G");
        }
        cmd.args(["-s", "--", &self.host, "sftp"]);
        Ok(cmd)
    }

    pub async fn resolve(&self) -> Result<Config, Failure> {
        self.validate()?;
        let out = timeout(Duration::from_secs(12), self.command(true)?.output())
            .await
            .map_err(|_| Failure::Timeout)?
            .map_err(|e| {
                if e.kind() == io::ErrorKind::NotFound {
                    Failure::Missing
                } else {
                    Failure::Config
                }
            })?;
        if !out.status.success() {
            return Err(Failure::Config);
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let get = |key: &str| text.lines().find_map(|l| l.strip_prefix(key));
        let user = get("user ").ok_or(Failure::Config)?;
        let host = get("hostname ").ok_or(Failure::Config)?;
        let port = get("port ").ok_or(Failure::Config)?;
        let address = if host.contains(':') {
            format!("{user}@[{host}]:{port}")
        } else {
            format!("{user}@{host}:{port}")
        };
        Ok(Config {
            identity: Identity {
                target: self.clone(),
                address,
            },
            proxy: get("proxyjump ").is_some() || get("proxycommand ").is_some(),
            missing_agent: crate::platform::agent_missing(get("identityagent ")),
        })
    }
}

// Drain stderr even after the diagnostic buffer fills. Never log or return the raw text.
pub async fn diagnose(mut stderr: ChildStderr, config: Config) -> Option<Failure> {
    let mut buf = [0; 4096];
    let mut tail = Vec::new();
    while let Ok(n) = stderr.read(&mut buf).await {
        if n == 0 {
            break;
        }
        tail.extend_from_slice(&buf[..n]);
        if tail.len() > 32768 {
            tail.drain(..tail.len() - 32768);
        }
    }
    classify(
        &String::from_utf8_lossy(&tail),
        config.proxy,
        config.missing_agent,
    )
}

fn classify(msg: &str, proxy: bool, missing_agent: bool) -> Option<Failure> {
    use Failure::*;
    let s = msg.to_ascii_lowercase();
    let has = |pattern: &str| s.contains(pattern);
    Some(
        if has("identification has changed")
            || has("host key has changed")
            || has("revoked host key")
        {
            ChangedKey
        } else if has("host key verification failed") || has("requested strict checking") {
            UnknownKey
        } else if has("subsystem request failed") {
            Subsystem
        } else if has("stdio forwarding failed")
            || has("channel 0: open failed")
            || (proxy
                && (has("kex_exchange_identification") || has("connection closed by unknown")))
        {
            Jump
        } else if has("agent refused")
            || has("signing failed")
            || (missing_agent && has("permission denied"))
        {
            Agent
        } else if has("permission denied")
            || has("authentication failed")
            || has("no more authentication methods")
        {
            Authentication
        } else if has("timed out") {
            Timeout
        } else if has("could not resolve hostname")
            || has("connection refused")
            || has("no route to host")
            || has("network is unreachable")
        {
            Network
        } else {
            return None;
        },
    )
}
