use super::*;
use cpui::{Context, Offscreen, Theme};
use std::time::{Duration, Instant};

struct Fixture {
    app: Browser,
    ctx: Context,
    screen: Offscreen,
    _runtime: tokio::runtime::Runtime,
    dir: tempfile::TempDir,
}
impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let roots = crate::demo(dir.path()).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut fixture = Self {
            app: Browser::new(roots, "临时演示 · 退出清空", rt.handle().clone()),
            ctx: Context::new(Theme::light().with_accent(cpui::Color::hex(0x126a74))),
            screen: Offscreen::new(1100., 680., 1.).unwrap(),
            _runtime: rt,
            dir,
        };
        fixture.settle();
        fixture
    }
    fn frame(&mut self) {
        self.ctx.frame(&mut self.screen, &mut self.app);
    }
    fn settle(&mut self) {
        let start = Instant::now();
        loop {
            self.frame();
            if !self.app.copying && self.app.panels.iter().all(|p| !p.loading) {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(2));
        }
        self.frame();
    }
    fn key(&mut self, key: Key) {
        self.ctx.input.push_key(key);
        self.settle();
    }
    fn click(&mut self, x: f32, y: f32) {
        self.ctx.input.pointer = Some((x, y));
        self.ctx.input.pressed = true;
        self.ctx.input.down = true;
        self.frame();
        self.ctx.input.down = false;
        self.ctx.input.released = true;
        self.settle();
    }
}

#[test]
fn navigating_keeps_the_source_selection() {
    let mut f = Fixture::new();
    f.key(Key::SelectAll);
    assert_eq!(f.app.panels[0].selected.len(), 2);
    f.key(Key::Tab);
    assert_eq!(f.app.active, 1);
    f.ctx.input.push_shortcut(Shortcut::command('l'));
    f.frame();
    let deep = "/data/jobs/01/02/03/04/05/06/07/08";
    f.ctx.input.text.push_str(deep);
    f.frame();
    assert_eq!(f.app.panels[1].address, deep);
    f.key(Key::F5);
    assert!(f.app.panels[0].batch(&f.app.panels[1]).is_err());
    f.key(Key::Enter);
    assert_eq!(f.app.panels[1].path().to_str(), Some(deep));
    assert_eq!(f.app.panels[0].selected.len(), 2);
    f.key(Key::Tab);
    f.key(Key::F5);
    let dst = f.dir.path().join("服务器").join(&deep[1..]);
    assert!(dst.join("Project_A/empty").is_dir(), "{}", f.app.status);
    assert_eq!(
        std::fs::read(dst.join("Project_A/.hidden")).unwrap(),
        b"hidden\n"
    );
    assert_eq!(std::fs::read(dst.join("input.toml")).unwrap(), b"n = 42\n");
    assert!(f.dir.path().join("本机/input.toml").exists());
    f.screen = Offscreen::new(760., 460., 1.).unwrap();
    f.settle();
}

#[test]
fn buttons_ignore_target_selection_and_copy_both_ways() {
    let mut f = Fixture::new();
    f.click(75., 243.);
    f.click(650., 211.);
    assert_eq!(f.app.panels[0].selected.first(), Some(&1));
    assert_eq!(f.app.panels[1].selected.first(), Some(&0));
    f.click(550., 295.);
    let remote = f.dir.path().join("服务器");
    assert_eq!(
        std::fs::read(remote.join("input.toml")).unwrap(),
        b"n = 42\n"
    );
    assert!(!remote.join("archive/input.toml").exists());
    f.click(650., 307.);
    f.click(550., 340.);
    assert_eq!(
        std::fs::read(f.dir.path().join("本机/output.log")).unwrap(),
        b"done\n"
    );
    assert!(remote.join("output.log").exists());
}

#[test]
fn divider_and_keyboard_navigation() {
    let mut f = Fixture::new();
    let before = f.app.split;
    f.ctx.input.pointer = Some((492., 300.));
    f.ctx.input.pressed = true;
    f.ctx.input.down = true;
    f.frame();
    f.ctx.input.pointer = Some((432., 300.));
    f.frame();
    f.ctx.input.down = false;
    f.ctx.input.released = true;
    f.settle();
    assert!((f.app.split - before + 60.).abs() < 3.);
    f.click(80., 211.);
    f.key(Key::Enter);
    assert_eq!(f.app.panels[0].path().to_str(), Some("/Project_A"));
    f.key(Key::Backspace);
    assert_eq!(f.app.panels[0].path().to_str(), Some("/"));
    f.ctx.input.push_shortcut(Shortcut::new(Key::Left).alt());
    f.settle();
    assert_eq!(f.app.panels[0].path().to_str(), Some("/Project_A"));
    f.ctx.input.push_shortcut(Shortcut::command('h'));
    f.settle();
    assert_eq!(f.app.panels[0].listing.as_ref().unwrap().entries.len(), 3);
}

#[test]
fn failed_navigation_never_silently_retargets() {
    let mut f = Fixture::new();
    f.key(Key::SelectAll);
    f.key(Key::Tab);
    f.ctx.input.push_shortcut(Shortcut::command('l'));
    f.frame();
    f.ctx.input.text.push_str("missing");
    f.key(Key::Enter);
    assert!(f.app.panels[1].error.is_some());
    assert!(!f.app.panels[1].ready());
    f.key(Key::Escape);
    assert!(f.app.panels[1].ready());
    assert_eq!(f.app.panels[1].address, "/");
    assert_eq!(f.app.panels[0].selected.len(), 2);
}

impl Fixture {
    fn wait_for(&mut self, check: impl Fn(&Browser) -> bool) {
        let start = Instant::now();
        loop {
            self.frame();
            if check(&self.app) {
                self.frame();
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(8),
                "{}",
                self.app
                    .server
                    .as_ref()
                    .unwrap()
                    .status(&self.app.panels[1])
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[test]
#[ignore = "binds one ephemeral loopback port, requires /usr/bin/sshd and non-root account"]
fn desktop_ssh_disconnect_and_reconnect_over_tcp() {
    use std::{
        fs,
        net::{Shutdown, TcpListener},
        os::fd::OwnedFd,
        process::Command,
    };
    let temp = crate::support::fixture(true, true).unwrap();
    let d = temp.path();
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let conf = d.join("client.conf");
    let config = fs::read_to_string(&conf)
        .unwrap()
        .lines()
        .map(|l| {
            if l.contains("ProxyCommand") {
                "    HostName 127.0.0.1"
            } else {
                l
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(&conf, config).unwrap();
    let known = d.join("known");
    fs::write(
        &known,
        fs::read_to_string(&known)
            .unwrap()
            .replace("fixture", &format!("[127.0.0.1]:{port}")),
    )
    .unwrap();
    let mut f = Fixture::new();
    let local = f.dir.path().join("本机");
    let home = d.join("data");
    fs::create_dir(home.join("深层")).unwrap();
    fs::write(home.join("深层/remote.txt"), "1").unwrap();
    f.app = Browser::desktop(local.clone(), f._runtime.handle().clone());
    f.ctx = Context::new(Theme::light());
    f.app.server.as_mut().unwrap().target.config = Some(conf);
    f.settle();
    f.key(Key::SelectAll);
    assert_eq!(f.app.panels[0].selected.len(), 2);
    f.click(685., 108.);
    f.ctx.input.text.push_str("fixture");
    f.frame();
    f.click(962., 108.);
    f.ctx.input.text.push_str(&port.to_string());
    f.frame();
    assert_eq!(f.app.server.as_ref().unwrap().target.host, "fixture");
    assert_eq!(f.app.server.as_ref().unwrap().target.port, port.to_string());
    for attempt in 0..2 {
        f.click(1058., 108.);
        assert!(f.app.server.as_ref().unwrap().phase == Phase::Connecting);
        let start = Instant::now();
        let socket = loop {
            match listener.accept() {
                Ok((socket, _)) => break socket,
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        && start.elapsed() < Duration::from_secs(5) =>
                {
                    std::thread::sleep(Duration::from_millis(10))
                }
                Err(e) => panic!("{e}"),
            }
        };
        let mut daemon = Command::new("/usr/bin/sshd")
            .args(["-i", "-e", "-oLogLevel=ERROR", "-f"])
            .arg(d.join("server.conf"))
            .stdin(OwnedFd::from(socket.try_clone().unwrap()))
            .stdout(OwnedFd::from(socket.try_clone().unwrap()))
            .spawn()
            .unwrap();
        f.wait_for(|b| b.panels[1].ready() && b.server.as_ref().unwrap().phase == Phase::Online);
        if attempt == 0 {
            assert_eq!(f.app.panels[1].path(), home);
            f.ctx.input.push_shortcut(Shortcut::command('l'));
            f.frame();
            f.ctx.input.text.push_str("深层");
            f.frame();
            f.key(Key::Enter);
            assert_eq!(f.app.panels[1].path(), home.join("深层"));
            f.key(Key::SelectAll);
            f.key(Key::F5);
            assert!(!local.join("remote.txt").exists());
            assert!(f.app.panels[1].batch(&f.app.panels[0]).is_err());
            socket.shutdown(Shutdown::Both).unwrap();
            f.wait_for(|b| matches!(b.server.as_ref().unwrap().phase, Phase::Offline(Some(_))));
            assert!(!f.app.panels[1].ready());
            assert_eq!(f.app.panels[1].listing.as_ref().unwrap().entries.len(), 1);
            fs::write(home.join("深层/new.txt"), "2").unwrap();
        } else {
            assert_eq!(f.app.panels[1].path(), home.join("深层"));
            assert_eq!(f.app.panels[1].listing.as_ref().unwrap().entries.len(), 2);
            assert_eq!(f.app.panels[0].selected.len(), 2);
            f.click(1058., 66.);
            assert!(matches!(
                f.app.server.as_ref().unwrap().phase,
                Phase::Offline(None)
            ));
        }
        let start = Instant::now();
        while daemon.try_wait().unwrap().is_none() {
            assert!(start.elapsed() < Duration::from_secs(4));
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[test]
#[ignore = "requires OpenSSH and non-root account"]
fn missing_restored_folder_requires_explicit_navigation() {
    use std::fs;
    let temp = crate::support::fixture(true, true).unwrap();
    let home = temp.path().join("data");
    let folder = home.join("jobs");
    fs::create_dir(&folder).unwrap();
    fs::create_dir(home.join("archive")).unwrap();
    fs::write(home.join("output.log"), b"done\n").unwrap();
    let mut f = Fixture::new();
    f.app = Browser::desktop(f.dir.path().join("本机"), f._runtime.handle().clone());
    f.ctx = Context::new(Theme::light().with_accent(cpui::Color::hex(0x126a74)));
    f.app.server.as_mut().unwrap().target = crate::remote::Target {
        host: "fixture".into(),
        port: String::new(),
        config: Some(temp.path().join("client.conf")),
    };
    f.settle();
    f.click(1058., 108.);
    f.wait_for(|b| b.panels[1].ready());
    assert_eq!(f.app.panels[1].path(), home);
    f.ctx.input.push_shortcut(Shortcut::command('l'));
    f.frame();
    f.ctx.input.text.push_str("jobs");
    f.frame();
    f.key(Key::Enter);
    assert_eq!(f.app.panels[1].path(), folder);
    f.click(1058., 66.);
    fs::rename(&folder, home.join("renamed")).unwrap();
    f.click(1058., 108.);
    f.wait_for(|b| b.panels[1].error.is_some());
    assert!(!f.app.panels[1].ready());
    assert!(f.app.panels[1].listing.is_none());
    assert_eq!(PathBuf::from(&f.app.panels[1].address), folder);
    f.click(626., 132.);
    f.wait_for(|b| b.panels[1].ready());
    assert_eq!(f.app.panels[1].path(), home);
}
