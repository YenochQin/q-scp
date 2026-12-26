#![cfg(target_os = "linux")]
//! A real SSH exchange over pipes. No listener, user config, agent, or host database.
mod support;
use futures_util::StreamExt;
use openssh_sftp_client::Sftp;
use std::{error::Error, fs, process::Stdio, time::Duration};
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
    let temp = support::fixture(restricted, posix)?;
    let dir = temp.path();
    let root = dir.join("data");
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
