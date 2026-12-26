use super::*;
use crate::directory::Kind;
use crate::{
    panel::{Endpoint, Move, Panel},
    support::fixture,
};
use std::{
    ffi::OsString,
    fs,
    os::unix::{ffi::OsStringExt, fs::symlink},
};

fn target(dir: &Path) -> Target {
    Target {
        host: "fixture".into(),
        port: String::new(),
        config: Some(dir.join("client.conf")),
    }
}

async fn next(s: &mut Session) -> Event {
    timeout(Duration::from_secs(6), s.events.recv())
        .await
        .unwrap()
        .unwrap()
}

async fn connect(t: Target) -> Result<(Session, Panel), Failure> {
    let mut s = Session::start(&Handle::current(), t, Waker::new(|| {}));
    loop {
        match next(&mut s).await {
            Event::Resolved(id) => assert!(id.address.ends_with(":22")),
            Event::Connected(path) => return Ok((s, Panel::at(Endpoint::Remote(1), path))),
            Event::Closed(err) => return Err(err),
            _ => panic!("listing before handshake"),
        }
    }
}

async fn read(s: &mut Session, p: &mut Panel, path: &str, hidden: bool) {
    p.hidden = hidden;
    p.address = path.into();
    s.load(p.submit().unwrap());
    match next(s).await {
        Event::Listed(req, result) => p.complete(req, result),
        Event::Closed(err) => panic!("session closed: {err:?}"),
        _ => panic!("unexpected connection event"),
    }
}

#[test]
fn untrusted_input_never_becomes_ssh_options_or_child_paths() {
    for name in [
        "",
        "-oProxyCommand=anything",
        "-a",
        "a b",
        "a\nb",
        "u@-v",
        "-x@host",
        "h;id",
        "a/..",
        "a@b@c",
        "$USER",
    ] {
        assert_eq!(
            Target {
                host: name.into(),
                ..Default::default()
            }
            .validate(),
            Err(Failure::InvalidTarget)
        );
    }
    for port in ["0", "65536", "22 -v", "+22", "-F"] {
        assert_eq!(
            Target {
                host: "alias".into(),
                port: port.into(),
                ..Default::default()
            }
            .validate(),
            Err(Failure::InvalidTarget)
        );
    }
    for host in ["alias", "me@my-host.example", "127.0.0.1", "user@::1"] {
        let t = Target {
            host: host.into(),
            port: "2200".into(),
            ..Default::default()
        };
        t.validate().unwrap();
        let cmd = t.command(false).unwrap();
        let args: Vec<_> = cmd
            .as_std()
            .get_args()
            .map(|s| s.to_str().unwrap())
            .collect();
        assert!(args.ends_with(&["-p", "2200", "-s", "--", host, "sftp"]));
        for opt in [
            "-oStrictHostKeyChecking=yes",
            "-oBatchMode=yes",
            "-oControlPath=none",
            "-oUpdateHostKeys=no",
        ] {
            assert!(args.contains(&opt));
        }
    }
    for path in [
        "",
        ".",
        "..",
        "/etc",
        "foo/bar",
        "bad/",
        "./name",
        "out\0side",
    ] {
        assert!(!child_name(Path::new(path)).unwrap_or(false));
    }
}

#[test]
fn late_directory_and_previous_connection_are_ignored() {
    let mut p = Panel::at(Endpoint::Remote(1), "/home".into());
    let previous = p.begin("/old".into(), Move::Visit, false);
    let mut p = Panel::at(Endpoint::Remote(2), "/home".into());
    let slow = p.begin("/slow".into(), Move::Visit, false);
    p.complete(previous, Ok(Listing::new("/old".into(), vec![], None)));
    assert!(p.loading && p.listing.is_none());
    p.address = "/fast".into();
    let fast = p.submit().unwrap();
    p.complete(
        fast,
        Ok(Listing::new(
            "/fast".into(),
            vec![Entry::remote("result".into(), Kind::File, None, None)],
            None,
        )),
    );
    p.complete(slow, Err(io::Error::other("late")));
    assert!(p.ready());
    assert_eq!(p.address, "/fast");
    assert_eq!(p.path(), Path::new("/fast"));
    assert_eq!(p.listing.as_ref().unwrap().entries[0].name, "result");
}

#[tokio::test]
#[ignore = "requires OpenSSH and non-root account"]
async fn ordinary_and_forced_sftp_browse_without_remote_commands() {
    for restricted in [false, true] {
        let tmp = fixture(restricted, true).unwrap();
        let dir = tmp.path();
        let root = dir.join("data");
        let nested = root.join("深层 '-*");
        fs::create_dir(&nested).unwrap();
        let raw = OsString::from_vec(b"- *?\n\xff".to_vec());
        fs::write(nested.join(&raw), b"real sftp").unwrap();
        fs::write(root.join(".hidden"), b"hidden").unwrap();
        symlink(".", root.join("link")).unwrap();
        let (mut session, mut panel) = connect(target(dir)).await.unwrap();
        assert_eq!(panel.home, root);
        read(&mut session, &mut panel, "~", false).await;
        let entries = &panel.listing.as_ref().unwrap().entries;
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].kind, Kind::Directory);
        assert_eq!(entries[1].kind, Kind::Link);
        read(&mut session, &mut panel, "深层 '-*", false).await;
        assert_eq!(panel.path(), nested);
        let file = &panel.listing.as_ref().unwrap().entries[0];
        assert_eq!(file.name, raw);
        assert_eq!(file.size, Some(9));
        read(&mut session, &mut panel, "missing", false).await;
        assert_eq!(panel.path(), nested);
        assert!(panel.error.as_ref().unwrap().contains("不存在"));
        read(&mut session, &mut panel, "~/", true).await;
        assert_eq!(panel.listing.as_ref().unwrap().entries.len(), 3);
        drop(session.requests);
        timeout(Duration::from_secs(3), session.task)
            .await
            .unwrap()
            .unwrap();
    }
}

#[tokio::test]
#[ignore = "requires OpenSSH and non-root account"]
async fn strict_host_keys_missing_agent_and_jump_errors_are_distinct() {
    let tmp = fixture(true, true).unwrap();
    let d = tmp.path();
    let known = d.join("known");
    let valid = fs::read_to_string(&known).unwrap();
    let config = d.join("client.conf");
    let original = fs::read_to_string(&config).unwrap();
    let t = target(d);
    for (trust, expected) in [
        (String::new(), Failure::UnknownKey),
        (
            format!(
                "fixture {}",
                fs::read_to_string(d.join("client.pub")).unwrap()
            ),
            Failure::ChangedKey,
        ),
    ] {
        fs::write(&known, &trust).unwrap();
        assert_eq!(connect(t.clone()).await.err(), Some(expected));
        assert_eq!(fs::read_to_string(&known).unwrap(), trust);
    }
    fs::write(&known, valid).unwrap();
    let no_key = original.replace(
        &format!("IdentityFile {}/client", d.display()),
        "IdentityFile none",
    );
    fs::write(&config, &no_key).unwrap();
    assert_eq!(
        connect(t.clone()).await.err(),
        Some(Failure::Authentication)
    );
    fs::write(
        &config,
        no_key.replace(
            "IdentityAgent none",
            &format!("IdentityAgent {}/missing.sock", d.display()),
        ),
    )
    .unwrap();
    assert_eq!(connect(t.clone()).await.err(), Some(Failure::Agent));
    fs::write(
        &config,
        "Host fixture\n    ProxyJump hop\nHost hop\n    ProxyCommand /usr/bin/false\n",
    )
    .unwrap();
    assert_eq!(connect(t).await.err(), Some(Failure::Jump));
}

#[tokio::test]
#[ignore = "requires OpenSSH and non-root account"]
async fn reverse_real_replies_and_change_paths_during_listing() {
    let tmp = fixture(true, true).unwrap();
    let root = tmp.path().join("data");
    fs::create_dir(root.join("A")).unwrap();
    fs::create_dir(root.join("B")).unwrap();
    for i in 0..200 {
        fs::write(root.join("A").join(format!("file-{i}")), b"a").unwrap();
    }
    fs::write(root.join("B/winner"), b"b").unwrap();
    let (mut session, mut p) = connect(target(tmp.path())).await.unwrap();
    p.address = "A".into();
    session.load(p.submit().unwrap());
    let Event::Listed(req, preview) = next(&mut session).await else {
        panic!()
    };
    p.complete(req, preview);
    assert!(p.loading && !p.ready());
    assert_eq!(p.listing.as_ref().unwrap().entries.len(), 64);
    let Event::Listed(slow, late) = next(&mut session).await else {
        panic!()
    };
    assert_eq!(late.as_ref().unwrap().entries.len(), 200);
    read(&mut session, &mut p, "~/B", false).await;
    p.complete(slow, late);
    assert_eq!(p.path(), root.join("B"));
    assert_eq!(Path::new(&p.address), root.join("B"));
    assert_eq!(p.listing.as_ref().unwrap().entries[0].name, "winner");
    p.address = "~/A".into();
    session.load(p.submit().unwrap());
    let Event::Listed(req, first) = next(&mut session).await else {
        panic!()
    };
    p.complete(req, first);
    p.address = "~/B".into();
    session.load(p.submit().unwrap());
    while p.loading {
        let Event::Listed(req, result) = next(&mut session).await else {
            panic!()
        };
        p.complete(req, result);
    }
    assert!(p.ready());
    assert_eq!(p.path(), root.join("B"));
    assert_eq!(p.listing.as_ref().unwrap().entries[0].name, "winner");
    drop(session.requests);
    session.task.await.unwrap();
}

#[tokio::test]
#[ignore = "requires ssh-agent, ssh-add and non-root OpenSSH"]
async fn authenticated_with_ephemeral_agent_only() {
    use std::process::Stdio;
    let tmp = fixture(true, true).unwrap();
    let d = tmp.path();
    let sock = d.join("agent.sock");
    let mut agent = tokio::process::Command::new("ssh-agent")
        .args(["-D", "-a"])
        .arg(&sock)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    timeout(Duration::from_secs(3), async {
        while !sock.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let added = tokio::process::Command::new("ssh-add")
        .env("SSH_AUTH_SOCK", &sock)
        .arg("-q")
        .arg(d.join("client"))
        .stdin(Stdio::null())
        .status()
        .await
        .unwrap();
    assert!(added.success());
    let config = d.join("client.conf");
    let settings = fs::read_to_string(&config)
        .unwrap()
        .replace(
            "IdentityAgent none",
            &format!("IdentityAgent {}", sock.display()),
        )
        .replace("/client\n", "/client.pub\n");
    fs::write(&config, settings).unwrap();
    fs::rename(d.join("client"), d.join("unused")).unwrap();
    let (mut session, mut p) = connect(target(d)).await.unwrap();
    read(&mut session, &mut p, "~", false).await;
    assert!(p.ready());
    drop(session.requests);
    session.task.await.unwrap();
    agent.kill().await.unwrap();
}
