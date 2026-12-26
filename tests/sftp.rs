//! A real SSH exchange over pipes. No listener, user config, agent, or host database.
use futures_util::StreamExt;
use openssh_sftp_client::Sftp;
use std::{
    error::Error,
    fs,
    os::unix::fs::PermissionsExt,
    process::{Command, Stdio},
    time::Duration,
};
use tokio::{process::Command as AsyncCommand, time::timeout};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[tokio::test]
#[ignore = "requires /usr/bin/sshd and a non-root account"]
async fn ssh_subsystem_and_commit_semantics() -> Result<()> {
    timeout(Duration::from_secs(30), async {
        for (restricted, posix) in [(false, true), (true, true), (true, false)] {
            probe(restricted, posix).await?;
        }
        Ok(())
    })
    .await?
}

async fn probe(restricted: bool, posix: bool) -> Result<()> {
    let temp = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in("/tmp")?;
    let dir = temp.path();
    for name in ["host", "client"] {
        assert!(
            Command::new("ssh-keygen")
                .current_dir(dir)
                .args(["-q", "-N", "", "-t", "ed25519", "-f", name])
                .status()?
                .success()
        );
    }
    let root = dir.join("data");
    fs::create_dir(&root)?;
    let d = dir.display();
    let service = format!(
        "internal-sftp -d {d}/data {}",
        if posix { "" } else { "-P posix-rename" }
    );
    let force = if restricted {
        format!("ForceCommand {service}")
    } else {
        String::new()
    };
    fs::write(
        dir.join("server.conf"),
        format!(
            "HostKey {d}/host
AuthorizedKeysFile {d}/client.pub
# The private temporary directory is under world-writable /tmp.
StrictModes no
PasswordAuthentication no
KbdInteractiveAuthentication no
UsePAM no
DisableForwarding yes
Subsystem sftp {service}
{force}
"
        ),
    )?;
    fs::write(
        dir.join("known"),
        format!("fixture {}", fs::read_to_string(dir.join("host.pub"))?),
    )?;
    fs::write(
        dir.join("client.conf"),
        format!(
            "Host fixture
    ProxyCommand /usr/bin/sshd -i -e -f {d}/server.conf
    IdentityFile {d}/client
    IdentitiesOnly yes
    IdentityAgent none
    UserKnownHostsFile {d}/known
    GlobalKnownHostsFile /dev/null
"
        ),
    )?;
    let mut child = AsyncCommand::new("ssh")
        .arg("-F")
        .arg(dir.join("client.conf"))
        .args([
            "-T",
            "-oBatchMode=yes",
            "-oStrictHostKeyChecking=yes",
            "-oUpdateHostKeys=no",
            "-s",
            "fixture",
            "sftp",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let client = Sftp::new(
        child.stdin.take().unwrap(),
        child.stdout.take().unwrap(),
        Default::default(),
    )
    .await?;
    assert_eq!(client.support_posix_rename(), posix);
    {
        let mut remote = client.fs();
        assert_eq!(remote.canonicalize(".").await?, root);
        // Only the local fixture creates initial files. Never probe a real user's paths.
        fs::write(root.join("old"), b"before")?;
        fs::write(root.join("new"), b"after")?;
        let mut entries = std::pin::pin!(remote.open_dir(".").await?.read_dir());
        let mut names = Vec::new();
        while let Some(item) = entries.next().await {
            names.push(item?.filename().to_owned());
        }
        assert!(names.contains(&"new".into()));
        assert!(remote.hard_link("new", "old").await.is_err());
        assert_eq!(fs::read(root.join("old"))?, b"before");
        remote.hard_link("new", "free").await?;
        assert_eq!(fs::read(root.join("free"))?, b"after");
        let result = remote.rename("new", "old").await;
        if posix {
            result?;
            assert_eq!(fs::read(root.join("old"))?, b"after");
            assert!(!root.join("new").exists());
        } else {
            assert!(result.is_err());
            assert_eq!(fs::read(root.join("old"))?, b"before");
            remote.rename("new", "unused").await?;
            assert_eq!(fs::read(root.join("unused"))?, b"after");
        }
    }
    client.close().await?;
    assert!(child.wait().await?.success());
    eprintln!("restricted={restricted}, posix-rename={posix} passed");
    Ok(())
}
