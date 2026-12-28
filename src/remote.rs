//! One task owns one SSH child. Each new connection gets fresh channels.
mod ssh;
use crate::completion::Query;
use crate::{
    directory::{Entry, Listing},
    panel::{Move, Request},
};
use cpui::Waker;
use futures_util::StreamExt;
use openssh_sftp_client::{Error, Sftp, error::SftpErrorKind};
pub use ssh::{Failure, Identity, Target};
use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    runtime::Handle,
    sync::{mpsc, watch},
    task::JoinHandle,
    time::timeout,
};

pub enum Event {
    Resolved(Identity),
    Connected(PathBuf),
    Listed(Request, io::Result<Listing>),
    Closed(Failure),
    Candidates(Query, Vec<std::ffi::OsString>),
}

pub struct Session {
    requests: watch::Sender<Option<Request>>,
    pub queries: watch::Sender<Option<Query>>,
    pub events: mpsc::Receiver<Event>,
    pub task: JoinHandle<()>,
}

struct Output {
    tx: mpsc::Sender<Event>,
    wake: Waker,
}

impl Output {
    async fn send(&self, event: Event) {
        if self.tx.send(event).await.is_ok() {
            self.wake.wake();
        }
    }
}

impl Session {
    pub fn start(runtime: &Handle, target: Target, wake: Waker) -> Self {
        let (requests, reader) = watch::channel(None);
        let (queries, edits) = watch::channel(None);
        let (tx, events) = mpsc::channel(4);
        let output = Output { tx, wake };
        let task = runtime.spawn(async move {
            if let Err(reason) = run(target, reader, edits, &output).await {
                output.send(Event::Closed(reason)).await;
            }
        });
        Self {
            requests,
            queries,
            events,
            task,
        }
    }

    pub fn load(&self, request: Request) {
        self.requests.send_replace(Some(request));
    }
}

type Requests = watch::Receiver<Option<Request>>;
async fn run(
    target: Target,
    mut requests: Requests,
    edits: watch::Receiver<Option<Query>>,
    output: &Output,
) -> Result<(), Failure> {
    let config = tokio::select! {
        result=target.resolve()=>result?,
        _=requests.changed()=>return Ok(()),
    };
    output.send(Event::Resolved(config.identity.clone())).await;
    let mut transport = Transport::spawn(config)?;
    let result = async {
        let (sftp, home) = tokio::select! {
            r=transport.handshake()=>r?,
            _=requests.changed()=>return Ok(()),
        };
        output.send(Event::Connected(home)).await;
        tokio::select! {
            _=transport.child.wait()=>Err(Failure::Disconnected),
            _=suggest(&sftp,edits,output)=>Ok(()),
            result=browse(&sftp,&mut requests,output)=>result,
        }
    }
    .await;
    let diagnostic = transport.finish().await;
    result.map_err(|fallback| diagnostic.unwrap_or(fallback))
}

pub struct Transport {
    child: tokio::process::Child,
    diagnostics: JoinHandle<Option<Failure>>,
}

impl Transport {
    fn spawn(config: ssh::Config) -> Result<Self, Failure> {
        let mut child = config
            .identity
            .target
            .command(false)?
            .spawn()
            .map_err(|_| Failure::Missing)?;
        let diagnostics = tokio::spawn(ssh::diagnose(child.stderr.take().unwrap(), config));
        Ok(Self { child, diagnostics })
    }

    async fn handshake(&mut self) -> Result<(Sftp, PathBuf), Failure> {
        let stdin = self.child.stdin.take().unwrap();
        let stdout = self.child.stdout.take().unwrap();
        timeout(Duration::from_secs(25), async move {
            let sftp = Sftp::new(stdin, stdout, Default::default())
                .await
                .map_err(|_| Failure::Subsystem)?;
            let home = sftp
                .fs()
                .canonicalize(".")
                .await
                .map_err(|_| Failure::Subsystem)?;
            if !crate::paths::Space::Sftp.valid(&home) {
                return Err(Failure::Subsystem);
            }
            Ok((sftp, home))
        })
        .await
        .map_err(|_| Failure::Timeout)?
    }

    pub async fn transfer(expected: &Identity, home: &Path) -> io::Result<(Self, Sftp)> {
        let config = expected
            .target
            .resolve()
            .await
            .map_err(|e| io::Error::other(e.message()))?;
        if config.identity != *expected {
            return Err(io::Error::other(tr!(
                "SSH 配置对应的主机、用户或端口已变更，请重新连接",
                "SSH host, user or port changed. Reconnect to continue."
            )));
        }
        let mut transport = Self::spawn(config).map_err(|e| io::Error::other(e.message()))?;
        match transport.handshake().await {
            Ok((sftp, path)) if path == home => Ok((transport, sftp)),
            Ok((sftp, _)) => {
                drop(sftp);
                transport.finish().await;
                Err(io::Error::other(tr!(
                    "SFTP 起始目录已变化，请重新连接",
                    "SFTP login directory changed. Reconnect to continue."
                )))
            }
            Err(e) => Err(io::Error::other(
                transport.finish().await.unwrap_or(e).message(),
            )),
        }
    }

    pub async fn finish(mut self) -> Option<Failure> {
        crate::platform::reap(&mut self.child).await;
        match timeout(Duration::from_secs(1), &mut self.diagnostics).await {
            Ok(result) => result.ok().flatten(),
            Err(_) => {
                self.diagnostics.abort();
                None
            }
        }
    }
}

async fn browse(sftp: &Sftp, requests: &mut Requests, output: &Output) -> Result<(), Failure> {
    while requests.changed().await.is_ok() {
        loop {
            let Some(mut req) = requests.borrow_and_update().clone() else {
                return Ok(());
            };
            // Superseded reads have no side effects. The library closes the dropped directory handle.
            let result = tokio::select! {
                update=requests.changed()=>{
                    if update.is_err(){return Ok(());}
                    continue;
                },
                r=timeout(Duration::from_secs(45),list(sftp,&mut req,output))=>r.map_err(|_|Failure::Timeout)??,
            };
            output.send(Event::Listed(req, result)).await;
            break;
        }
    }
    Ok(())
}

pub(crate) fn child_name(path: &Path) -> io::Result<bool> {
    let bytes = path.as_os_str().as_encoded_bytes();
    match bytes {
        b"." | b".." => Ok(false),
        b"" => Err(io::Error::other(tr!(
            "服务端返回空文件名",
            "Server returned an empty filename"
        ))),
        _ if !crate::paths::representable(path) || bytes.contains(&b'/') || bytes.contains(&0) => {
            Err(io::Error::other(tr!(
                "服务端返回非法子路径",
                "Server returned an invalid child path"
            )))
        }
        _ => Ok(true),
    }
}

fn directory_error(err: Error) -> Result<io::Error, Failure> {
    let Error::SftpError(kind, _) = err else {
        return Err(Failure::Disconnected);
    };
    Ok(io::Error::other(match kind {
        SftpErrorKind::NoSuchFile => tr!("远端目录不存在", "Remote directory not found"),
        SftpErrorKind::PermDenied => tr!(
            "无权读取远端目录",
            "Permission denied reading the remote directory"
        ),
        _ => tr!(
            "无法读取远端目录，请检查路径或权限",
            "Cannot read remote directory. Check the path and permissions."
        ),
    }))
}

async fn list(
    sftp: &Sftp,
    req: &mut Request,
    output: &Output,
) -> Result<io::Result<Listing>, Failure> {
    let dir = match sftp.fs().open_dir(&req.path).await {
        Ok(dir) => dir,
        Err(e) if matches!(req.movement, Move::Address) => {
            // SFTP v3 can report NoSuchFile for OPENDIR on a regular file.
            // Confirm the type before falling back to the parent directory.
            let original = directory_error(e)?;
            let attr = match sftp.fs().symlink_metadata(&req.path).await {
                Ok(attr) => attr,
                Err(Error::SftpError(..)) => return Ok(Err(original)),
                Err(_) => return Err(Failure::Disconnected),
            };
            let Some(name) = req
                .path
                .file_name()
                .filter(|_| attr.file_type().is_some_and(|t| t.is_file()))
            else {
                return Ok(Err(original));
            };
            req.hidden |= name.as_encoded_bytes().starts_with(b".");
            req.movement = Move::Reveal(name.to_owned());
            req.path.pop();
            match sftp.fs().open_dir(&req.path).await {
                Ok(dir) => dir,
                Err(e) => return Ok(Err(directory_error(e)?)),
            }
        }
        Err(e) => return Ok(Err(directory_error(e)?)),
    };
    let mut stream = std::pin::pin!(dir.read_dir());
    let mut entries = Vec::new();
    while let Some(item) = stream.next().await {
        let item = match item {
            Ok(item) => item,
            Err(e) => return Ok(Err(directory_error(e)?)),
        };
        let path = item.filename();
        match child_name(path) {
            Ok(false) => continue,
            Err(e) => return Ok(Err(e)),
            Ok(true) => {}
        }
        let name = path.as_os_str();
        if !req.hidden && name.as_encoded_bytes().starts_with(b".") {
            continue;
        }
        entries.push(Entry::from_sftp(name, item.metadata()));
        // One bounded preview, then a complete sorted list. Never clone the entire tree.
        if entries.len() == 64 && !matches!(req.movement, Move::Reveal(_)) {
            let mut preview = Listing::new(req.path.clone(), entries.clone(), None);
            preview.partial = true;
            output.send(Event::Listed(req.clone(), Ok(preview))).await;
        }
    }
    let path = req.path.clone();
    tokio::task::spawn_blocking(move || Listing::new(path, entries, None))
        .await
        .map(Ok)
        .map_err(|_| Failure::Disconnected)
}

#[cfg(all(test, target_os = "linux"))]
mod tests;

async fn suggest(sftp: &Sftp, mut edits: watch::Receiver<Option<Query>>, output: &Output) {
    while edits.changed().await.is_ok() {
        loop {
            let Some(query) = edits.borrow_and_update().clone() else {
                break;
            };
            let fetch = async {
                let mut stream = Box::pin(sftp.fs().open_dir(&query.parent).await?.read_dir());
                let mut names = Vec::new();
                while let Some(item) = stream.next().await {
                    let item = item?;
                    if item.file_type().is_some_and(|t| t.is_dir())
                        && child_name(item.filename()).unwrap_or(false)
                    {
                        names.push(item.filename().as_os_str().to_owned());
                    }
                }
                tokio::task::spawn_blocking(move || {
                    names.sort_unstable();
                    names
                })
                .await
                .map_err(Error::from)
            };
            tokio::select! {
                update=edits.changed()=>{if update.is_err(){return;}continue;}
                names=timeout(Duration::from_secs(10),fetch)=>{
                    let names=names.ok().and_then(Result::ok).unwrap_or_default();
                    output.send(Event::Candidates(query,names)).await;
                    break;
                }
            }
        }
    }
}
