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
fn local_address_clear_type_paste_and_reveal_file() {
    let mut f = hosts_fixture();
    let home = f.app.panels[0].path().to_owned();
    let folder = home.join("实验 数据");
    std::fs::create_dir(&folder).unwrap();
    for i in 0..100 {
        std::fs::write(folder.join(format!("{i:03}.txt")), "").unwrap();
    }
    let file = folder.join("结果 1");
    std::fs::write(&file, "done").unwrap();
    std::fs::write(folder.join(".hidden"), "").unwrap();
    f.click(412., 136.);
    assert!(f.app.panels[0].address.is_empty());
    f.ctx.input.text.push_str("实验 数据");
    f.frame();
    assert_eq!(f.app.panels[0].address, "实验 数据");
    f.key(Key::Escape);
    assert_eq!(PathBuf::from(&f.app.panels[0].address), home);

    f.click(412., 136.);
    f.ctx.input.push_shortcut(Shortcut::command('v'));
    f.ctx.input.text.push_str(file.to_str().unwrap());
    f.frame();
    assert_eq!(f.app.panels[0].path(), home);
    f.click(460., 136.);
    let p = &f.app.panels[0];
    assert_eq!(p.path(), folder, "{:?}", p.error);
    assert!(p.ready() && p.scroll.0 > 0);
    assert_eq!(p.selected, [100].into());
    assert_eq!(p.cursor, Some(100));
    assert_eq!(p.back, [home]);

    f.edit_path(".hidden");
    f.key(Key::Enter);
    let p = &f.app.panels[0];
    assert!(p.hidden && p.ready());
    assert_eq!(p.selected, [0].into());
    assert_eq!(p.back.len(), 1);

    f.edit_path("missing");
    f.key(Key::Enter);
    let p = &f.app.panels[0];
    assert!(p.error.is_some());
    assert_eq!(p.path(), folder);
    assert_eq!(p.address, "missing");
}

#[test]
fn server_address_clear_keeps_focus_for_typing_and_pasting() {
    let mut f = Fixture::new();
    f.click(1006., 134.);
    assert!(f.app.panels[1].address.is_empty());
    f.ctx.input.text.push_str("/data");
    f.frame();
    assert_eq!(f.app.panels[1].address, "/data");
    f.key(Key::Escape);
    assert_eq!(f.app.panels[1].address, "/");

    f.click(1006., 134.);
    f.ctx.input.push_shortcut(Shortcut::command('v'));
    f.ctx.input.text.push_str("/data/jobs");
    f.frame();
    assert_eq!(f.app.panels[1].address, "/data/jobs");
    assert_eq!(f.app.panels[1].path(), std::path::Path::new("/"));
    f.key(Key::Enter);
    assert_eq!(f.app.panels[1].path(), std::path::Path::new("/data/jobs"));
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
    f.ctx
        .input
        .push_shortcut(Command::Hidden.shortcut().unwrap());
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

#[cfg(target_os = "linux")]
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
    f.app.server.as_mut().unwrap().current.target.config = Some(conf);
    f.settle();
    f.key(Key::SelectAll);
    assert_eq!(f.app.panels[0].selected.len(), 2);
    f.click(685., 108.);
    f.ctx.input.text.push_str("fixture");
    f.frame();
    f.click(962., 108.);
    f.ctx.input.text.push_str(&port.to_string());
    f.frame();
    assert_eq!(
        f.app.server.as_ref().unwrap().current.target.host,
        "fixture"
    );
    assert_eq!(
        f.app.server.as_ref().unwrap().current.target.port,
        port.to_string()
    );
    for attempt in 0..2 {
        f.click(1058., 108.);
        assert!(f.app.server.as_ref().unwrap().current.phase == Phase::Connecting);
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
        f.wait_for(|b| {
            b.panels[1].ready() && b.server.as_ref().unwrap().current.phase == Phase::Online
        });
        if attempt == 0 {
            assert_eq!(f.app.panels[1].path(), home);
            f.ctx.input.push_shortcut(Shortcut::command('l'));
            f.frame();
            f.ctx.input.text.push_str("深层");
            f.frame();
            f.key(Key::Enter);
            assert_eq!(f.app.panels[1].path(), home.join("深层"));
            f.key(Key::SelectAll);
            f.ctx.input.push_shortcut(Shortcut::command('l'));
            f.frame();
            f.key(Key::F5);
            assert!(f.app.queue.jobs.is_empty());
            f.key(Key::Escape);
            assert!(!local.join("remote.txt").exists());
            assert!(f.app.panels[1].batch(&f.app.panels[0]).is_err());
            socket.shutdown(Shutdown::Both).unwrap();
            f.wait_for(|b| {
                matches!(
                    b.server.as_ref().unwrap().current.phase,
                    Phase::Offline(Some(_))
                )
            });
            assert!(!f.app.panels[1].ready());
            assert_eq!(f.app.panels[1].listing.as_ref().unwrap().entries.len(), 1);
            fs::write(home.join("深层/new.txt"), "2").unwrap();
        } else {
            assert_eq!(f.app.panels[1].path(), home.join("深层"));
            assert_eq!(f.app.panels[1].listing.as_ref().unwrap().entries.len(), 2);
            assert_eq!(f.app.panels[0].selected.len(), 2);
            f.click(1058., 66.);
            assert!(matches!(
                f.app.server.as_ref().unwrap().current.phase,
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

#[cfg(target_os = "linux")]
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
    f.app.server.as_mut().unwrap().current.target = crate::remote::Target {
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

#[cfg(target_os = "linux")]
fn sftp_browser() -> (tempfile::TempDir, Fixture) {
    let temp = crate::support::fixture(true, true).unwrap();
    let mut f = Fixture::new();
    f.app = Browser::desktop(f.dir.path().join("本机"), f._runtime.handle().clone());
    f.ctx = Context::new(Theme::light().with_accent(cpui::Color::hex(0x126a74)));
    f.app.server.as_mut().unwrap().current.target = crate::remote::Target {
        host: "fixture".into(),
        port: String::new(),
        config: Some(temp.path().join("client.conf")),
    };
    f.settle();
    f.click(1058., 108.);
    f.wait_for(|b| b.panels[1].ready());
    (temp, f)
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires local OpenSSH"]
fn sftp_clear_and_paste_server_address_then_click_go() {
    let (remote, mut f) = sftp_browser();
    let home = remote.path().join("data");
    let folder = home.join("实验 数据");
    std::fs::create_dir(&folder).unwrap();
    f.click(1006., 167.);
    assert!(f.app.panels[1].address.is_empty());
    f.ctx.input.push_shortcut(Shortcut::command('v'));
    f.ctx.input.text.push_str("~/实验 数据");
    f.frame();
    assert_eq!(f.app.panels[1].path(), home);
    assert_eq!(f.app.panels[1].address, "~/实验 数据");
    f.click(1058., 167.);
    assert_eq!(f.app.panels[1].path(), folder);
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires local OpenSSH"]
fn sftp_pasted_file_selects_exact_row_after_sorting() {
    let (remote, mut f) = sftp_browser();
    let home = remote.path().join("data");
    let folder = home.join("实验 数据");
    std::fs::create_dir(&folder).unwrap();
    for i in 0..100 {
        std::fs::write(folder.join(format!("{i:03}.txt")), "").unwrap();
    }
    let file = folder.join("结果 1");
    std::fs::write(&file, "done").unwrap();
    std::fs::write(folder.join(".hidden"), "").unwrap();
    f.click(1006., 167.);
    f.ctx.input.push_shortcut(Shortcut::command('v'));
    f.ctx.input.text.push_str(file.to_str().unwrap());
    f.frame();
    f.key(Key::Enter);
    let p = &f.app.panels[1];
    assert_eq!(p.path(), folder, "{:?}", p.error);
    assert!(p.ready());
    assert_eq!(p.cursor, Some(100));
    assert_eq!(p.selected, [100].into());
    assert!(p.scroll.0 > 0);
    assert_eq!(p.back, [home]);

    f.edit_path(".hidden");
    f.key(Key::Enter);
    let p = &f.app.panels[1];
    assert!(p.hidden && p.ready());
    assert_eq!(p.selected, [0].into());
    assert_eq!(p.listing.as_ref().unwrap().entries[0].name, ".hidden");
    assert_eq!(p.back.len(), 1);

    f.edit_path("~/missing");
    f.key(Key::Enter);
    let p = &f.app.panels[1];
    assert!(p.error.is_some());
    assert_eq!(p.path(), folder);
    assert_eq!(p.address, "~/missing");
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires local OpenSSH"]
fn sftp_buttons_and_f5_use_current_directory_both_ways() {
    use std::fs;
    for first_button in [true, false] {
        let (remote, mut f) = sftp_browser();
        let home = remote.path().join("data");
        let local = f.dir.path().join("本机");
        f.key(Key::Tab);
        f.key(Key::SelectAll);
        assert_eq!(f.app.panels[0].selected.len(), 2);
        if first_button {
            f.click(550., 295.);
        } else {
            f.key(Key::F5);
        }
        f.wait_for(|b| b.queue.jobs.len() == 2 && !b.queue.busy() && b.panels[1].ready());
        for j in &f.app.queue.jobs {
            let r = j.result.as_ref().unwrap();
            assert_eq!(r.label(), "成功", "{:?}", r.notes);
        }
        assert!(home.join("Project_A/empty").is_dir());
        assert_eq!(fs::read(home.join("input.toml")).unwrap(), b"n = 42\n");
        let back = f.dir.path().join("back");
        fs::create_dir(&back).unwrap();
        f.ctx.input.push_shortcut(Shortcut::command('l'));
        f.frame();
        f.ctx.input.text.push_str(back.to_str().unwrap());
        f.frame();
        f.key(Key::Enter);
        assert_eq!(f.app.panels[0].path(), back);
        f.key(Key::Tab);
        f.key(Key::SelectAll);
        assert_eq!(f.app.panels[1].selected.len(), 2);
        if first_button {
            f.key(Key::F5);
        } else {
            // Expanding the queue shortens the panes. Collapse it before clicking.
            f.app.queue.collapsed = true;
            f.settle();
            f.click(550., 332.);
        }
        f.wait_for(|b| b.queue.jobs.len() == 4 && !b.queue.busy() && b.panels[0].ready());
        for j in &f.app.queue.jobs {
            let r = j.result.as_ref().unwrap();
            assert_eq!(r.label(), "成功", "{:?}", r.notes);
        }
        for item in ["input.toml", "Project_A/readme.txt", "Project_A/.hidden"] {
            assert_eq!(
                fs::read(local.join(item)).unwrap(),
                fs::read(back.join(item)).unwrap()
            );
            assert_eq!(
                fs::read(local.join(item)).unwrap(),
                fs::read(home.join(item)).unwrap()
            );
        }
        assert!(back.join("Project_A/empty").is_dir());
        assert_eq!(f.app.panels[0].listing.as_ref().unwrap().entries.len(), 2);
    }
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires local OpenSSH"]
fn sftp_waiting_conflict_does_not_block_browsing_or_follow_new_server() {
    let (remote, mut f) = sftp_browser();
    let path = remote.path().join("data/input.toml");
    std::fs::write(&path, b"old").unwrap();
    f.click(90., 243.);
    f.key(Key::F5);
    f.wait_for(|b| {
        b.queue
            .jobs
            .first()
            .is_some_and(|j| j.progress().conflict.is_some())
    });
    let second = crate::support::fixture(false, true).unwrap();
    let server = f.app.server.as_mut().unwrap();
    server.disconnect(&mut f.app.panels[1], None);
    server.current.target.config = Some(second.path().join("client.conf"));
    server.start(
        &mut f.app.panels[1],
        &f.app.runtime,
        cpui::Waker::new(|| {}),
    );
    f.wait_for(|b| b.panels[1].ready());
    assert_eq!(f.app.panels[1].path(), second.path().join("data"));
    f.app.queue.jobs[0].answer(crate::transfer::Decision::Replace);
    f.wait_for(|b| !b.queue.busy());
    assert_eq!(std::fs::read(path).unwrap(), b"n = 42\n");
    assert!(!second.path().join("data/input.toml").exists());
    assert!(f.app.panels[1].listing.as_ref().unwrap().entries.is_empty());
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires local OpenSSH"]
fn sftp_conflict_button_and_large_list_remain_interactive() {
    let (remote, mut f) = sftp_browser();
    let dst = remote.path().join("data/input.toml");
    std::fs::write(&dst, b"old").unwrap();
    let local = f.dir.path().join("本机");
    for i in 0..1000 {
        std::fs::write(local.join(format!("z-item-{i}")), b"x").unwrap();
    }
    f.click(90., 243.);
    f.key(Key::F5);
    f.wait_for(|b| {
        b.queue
            .jobs
            .first()
            .is_some_and(|j| j.progress().conflict.is_some())
    });
    f.ctx.input.push_shortcut(Shortcut::command('r'));
    f.settle();
    f.key(Key::SelectAll);
    assert_eq!(f.app.panels[0].selected.len(), 1002);
    f.ctx.input.pointer = Some((100., 234.));
    f.ctx.input.scroll = 4300.;
    f.frame();
    f.ctx.input.push_shortcut(Shortcut::command('l'));
    f.frame();
    f.ctx.input.text.push_str("测试");
    f.frame();
    assert_eq!(f.app.panels[0].address, "测试");
    f.key(Key::Escape);
    f.click(312., 568.);
    f.wait_for(|b| !b.queue.busy());
    assert_eq!(std::fs::read(dst).unwrap(), b"n = 42\n");
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires OpenSSH, /usr/bin/python3 and /usr/lib/ssh/sftp-server"]
fn sftp_active_write_allows_navigation_and_cancel_on_exit() {
    let (remote, mut f) = sftp_browser();
    crate::tests::inject_sftp_fault(remote.path(), "slow");
    let local = f.dir.path().join("本机");
    std::fs::write(local.join("input.toml"), vec![42; 8 * 1024 * 1024]).unwrap();
    for i in 0..1000 {
        std::fs::write(local.join(format!("z-{i}")), b"data").unwrap();
    }
    f.key(Key::Tab);
    f.ctx.input.push_shortcut(Shortcut::command('r'));
    f.settle();
    f.click(80., 243.);
    f.key(Key::F5);
    f.key(Key::F5);
    f.wait_for(|b| b.queue.jobs.first().is_some_and(|j| j.progress().bytes > 0));
    assert_eq!(f.app.queue.jobs.len(), 1);
    f.drag_to((80., 275.), (650., 305.));
    f.wait_for(|b| b.queue.jobs.len() == 2 && !b.queue.jobs[1].active());
    assert!(f.app.queue.jobs[0].active());
    assert_eq!(
        std::fs::read(remote.path().join("data/z-0")).unwrap(),
        b"data"
    );
    f.key(Key::SelectAll);
    assert_eq!(f.app.panels[0].selected.len(), 1002);
    f.ctx.input.pointer = Some((100., 232.));
    f.ctx.input.scroll = 4400.;
    f.frame();
    f.ctx.input.push_shortcut(Shortcut::command('l'));
    f.frame();
    f.ctx.input.text.push_str("测试目录");
    f.frame();
    assert_eq!(f.app.panels[0].address, "测试目录");
    f.edit_path("Project_A");
    f.key(Key::Enter);
    assert_eq!(f.app.panels[0].path(), local.join("Project_A"));
    assert!(!f.app.close_requested(Window::MAIN));
    f.settle();
    assert!(f.app.exit == Exit::Confirm);
    f.click(258., 25.);
    assert!(f.app.exit == Exit::Waiting);
    f.wait_for(|b| !b.queue.busy());
    assert!(f.app.queue.jobs[0].result.as_ref().unwrap().cancelled);
    assert_eq!(
        std::fs::read_dir(remote.path().join("data"))
            .unwrap()
            .count(),
        1
    );
    assert!(f.app.close_requested(Window::MAIN));
}

impl Fixture {
    fn drag_to(&mut self, from: (f32, f32), to: (f32, f32)) {
        self.ctx.input.pointer = Some(from);
        self.ctx.input.down = true;
        self.ctx.input.pressed = true;
        self.frame();
        self.ctx.input.pointer = Some(to);
        self.frame();
        self.frame();
        assert!(self.app.drag.is_some());
        self.ctx.input.down = false;
        self.ctx.input.released = true;
        self.settle();
    }
}

#[test]
fn drag_to_rows_blank_and_address() {
    let mut f = Fixture::new();
    let server = f.dir.path().join("服务器");
    f.key(Key::SelectAll);
    for to in [(640., 275.), (80., 211.), (130., 98.)] {
        f.drag_to((80., 243.), to);
        assert!(!server.join("input.toml").exists());
    }
    f.drag_to((80., 243.), (640., 211.));
    assert!(
        server.join("archive/Project_A/empty").is_dir(),
        "{}",
        f.app.status
    );
    assert!(server.join("archive/input.toml").is_file());
    f.click(80., 211.);
    f.drag_to((80., 243.), (640., 436.));
    assert!(server.join("input.toml").is_file(), "{}", f.app.status);
    assert!(!server.join("Project_A").exists());
    f.drag_to((80., 211.), (675., 134.));
    assert!(server.join("Project_A/empty").is_dir(), "{}", f.app.status);
}

impl Fixture {
    fn edit_path(&mut self, input: &str) {
        self.ctx.input.push_shortcut(Shortcut::command('l'));
        self.frame();
        self.ctx.input.text.push_str(input);
        self.frame();
    }
}

#[test]
fn completion_edits_only_and_refresh_tracks_original_names() {
    let mut f = Fixture::new();
    f.edit_path("Proj");
    assert_eq!(f.app.panels[0].completion.candidates, ["Project_A"]);
    f.key(Key::Tab);
    assert_eq!(f.app.panels[0].address, "Project_A/");
    assert_eq!(f.app.panels[0].path(), std::path::Path::new("/"));
    f.key(Key::Enter);
    assert_eq!(f.app.panels[0].path(), std::path::Path::new("/Project_A"));
    f.edit_path("/Project_A/em");
    f.wait_for(|b| !b.panels[0].completion.candidates.is_empty());
    f.key(Key::Tab);
    assert_eq!(f.app.panels[0].address, "/Project_A/empty/");
    assert!(f.app.queue.jobs.is_empty());
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires local OpenSSH"]
fn remote_suggestions_and_drag_to_child_directory() {
    let (remote, mut f) = sftp_browser();
    let home = remote.path().join("data");
    std::fs::create_dir_all(home.join("目标/一级")).unwrap();
    std::fs::write(home.join("目标/一.txt"), b"text").unwrap();
    f.edit_path("~/目标/一");
    f.wait_for(|b| !b.panels[1].completion.candidates.is_empty());
    assert_eq!(f.app.panels[1].completion.candidates, ["一级"]);
    f.key(Key::Tab);
    assert_eq!(f.app.panels[1].address, "~/目标/一级/");
    f.key(Key::Escape);
    f.ctx.input.push_shortcut(Shortcut::command('r'));
    f.settle();
    f.drag_to((90., 243.), (650., 244.));
    f.wait_for(|b| !b.queue.jobs.is_empty() && !b.queue.busy());
    assert_eq!(
        std::fs::read(home.join("目标/input.toml")).unwrap(),
        b"n = 42\n"
    );
    assert!(!home.join("input.toml").exists());
}

#[test]
fn favorites_and_navigation_survive_restart_without_connecting() {
    use crate::state::Store;
    let mut f = Fixture::new();
    let state = f.dir.path().join("state");
    let home = f.dir.path().join("本机");
    f.ctx = Context::new(Theme::light());
    let handle = f._runtime.handle().clone();
    let browser = || Browser::desktop(home.clone(), handle.clone());
    f.app = browser().with_state(Store::at(state.clone()));
    f.settle();
    f.edit_path("Project_A");
    f.key(Key::Enter);
    f.click(361., 67.);
    f.click(410., 105.);
    assert_eq!(f.app.panels[0].favorites, vec![home.join("Project_A")]);
    f.click(450., 66.);
    f.settle();
    f.app = browser();
    f.app = browser().with_state(Store::at(state.clone()));
    f.settle();
    assert_eq!(f.app.panels[0].path(), home.join("Project_A"));
    assert!(f.app.panels[0].hidden);
    assert_eq!(f.app.panels[0].back, vec![home.clone()]);
    assert_eq!(f.app.panels[0].favorites, vec![home.join("Project_A")]);
    assert!(f.app.server.as_ref().unwrap().current.session.is_none());
    f.app = browser();
    std::fs::rename(home.join("Project_A"), home.join("moved")).unwrap();
    f.app = browser().with_state(Store::at(state));
    f.settle();
    assert!(f.app.panels[0].error.is_some());
    assert!(f.app.panels[0].listing.is_none());
    f.click(30., 96.);
    assert!(f.app.panels[0].ready());
    assert_eq!(f.app.panels[0].path(), home);
}

#[test]
fn changed_target_or_connection_invalidates_drag() {
    let mut f = Fixture::new();
    let origin = Origin { side: 0, row: 1 };
    let d = Drag::start_pair(f.app.panels.each_ref(), origin);
    let actions = [
        Action::default(),
        Action {
            hover: Some(Zone::Current),
            ..Default::default()
        },
    ];
    let right = &mut f.app.panels[1];
    let mut req = right.begin("/archive".into(), Move::Visit, false);
    let result = req.local_list(|_, _| {});
    right.complete(req, result);
    assert!(d.finish(&f.app.panels, &actions).is_err());
    let d = Drag::start_pair(f.app.panels.each_ref(), origin);
    f.app.panels[1].endpoint = Endpoint::Remote(3);
    assert!(d.finish(&f.app.panels, &actions).is_err());
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires local OpenSSH"]
fn drag_download_into_local_subdir_rejects_link_and_dirty_path() {
    let (temp, mut f) = sftp_browser();
    let data = temp.path().join("data");
    std::fs::write(data.join("report"), b"download").unwrap();
    std::os::unix::fs::symlink(".", data.join("alias")).unwrap();
    f.ctx.input.push_shortcut(Shortcut::command('r'));
    f.settle();
    f.drag_to((90., 243.), (635., 243.));
    assert!(f.app.queue.jobs.is_empty());
    f.click(650., 276.);
    f.edit_path("unsubmitted");
    f.drag_to((90., 243.), (635., 438.));
    assert!(f.app.queue.jobs.is_empty());
    f.click(665., 169.);
    f.key(Key::Escape);
    f.drag_to((639., 276.), (88., 212.));
    f.wait_for(|b| !b.queue.jobs.is_empty() && !b.queue.busy());
    assert_eq!(
        std::fs::read(f.dir.path().join("本机/Project_A/report")).unwrap(),
        b"download"
    );
    assert!(!f.dir.path().join("本机/report").exists());
}

#[test]
fn refresh_preserves_selected_and_top_visible_names() {
    let mut f = Fixture::new();
    let dir = f.dir.path().join("本机");
    for i in 0..1500 {
        std::fs::write(dir.join(format!("z-{i:04}")), b"").unwrap();
    }
    f.ctx.input.push_shortcut(Shortcut::command('r'));
    f.settle();
    f.ctx.input.pointer = Some((100., 300.));
    f.ctx.input.scroll = 4600.;
    f.settle();
    f.click(110., 254.);
    let p = &f.app.panels[0];
    assert!(p.scroll.0 > 10);
    let row = p.scroll.0;
    let selected = *p.selected.first().unwrap();
    for i in 0..10 {
        std::fs::write(dir.join(format!("insert-{i}")), b"").unwrap();
    }
    f.ctx.input.push_shortcut(Shortcut::command('r'));
    f.settle();
    let p = &f.app.panels[0];
    assert_eq!(p.selected.first(), Some(&(selected + 10)));
    assert_eq!(p.scroll.0, row + 10);
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "creates 100000 empty files in a private tmpfs directory"]
fn local_large_directory_frames() {
    let scratch = tempfile::tempdir_in("/tmp").unwrap();
    let mut f = Fixture::new();
    let mut prev = 0;
    for count in [1000usize, 10000, 100000] {
        for i in prev..count {
            std::fs::File::create_new(scratch.path().join(format!("file-{i:06}"))).unwrap();
        }
        prev = count;
        for _ in 0..3 {
            f.app.panels[0] = Panel::at(Endpoint::Desktop, scratch.path().to_owned());
            let panel = &mut f.app.panels[0];
            let mut req = panel.begin(scratch.path().to_owned(), Move::Refresh, false);
            let mut first = None;
            let start = Instant::now();
            let result = req.local_list(|req, preview| {
                assert!(preview.partial);
                assert_eq!(preview.entries.len(), 64);
                f.app.panels[0].complete(req.clone(), Ok(preview));
                f.frame();
                first = Some(start.elapsed());
            });
            f.app.panels[0].complete(req, result);
            f.frame();
            let full = start.elapsed();
            assert_eq!(
                f.app.panels[0].listing.as_ref().unwrap().entries.len(),
                count
            );
            f.ctx.input.pointer = Some((70., 250.));
            let mut frames = Vec::new();
            for _ in 0..60 {
                f.ctx.input.scroll = 240.;
                let tick = Instant::now();
                f.frame();
                frames.push(tick.elapsed());
            }
            frames.sort_unstable();
            let hwm = std::fs::read_to_string("/proc/self/status").unwrap();
            let peak = hwm.lines().find(|l| l.starts_with("VmHWM")).unwrap();
            println!(
                "{count}: first {:?}, full {full:?}, scroll p95 {:?}, {peak}",
                first.unwrap(),
                frames[56]
            );
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires local OpenSSH"]
fn restart_requires_explicit_reconnect_and_retransfer() {
    use crate::state::Store;
    let (remote, mut f) = sftp_browser();
    let data = remote.path().join("data");
    let state = f.dir.path().join("settings");
    let local = f.dir.path().join("本机");
    let loaded = Store::at(state.clone()).unwrap();
    let host = f
        .app
        .server
        .as_ref()
        .unwrap()
        .current
        .resolved
        .as_ref()
        .unwrap()
        .clone();
    f.app.panels[0].selected.insert(1);
    f.app
        .queue
        .enqueue(
            &f.app.panels,
            &Selection::selected(0, &f.app.panels[0]),
            &host,
        )
        .unwrap();
    loaded
        .store
        .writer
        .register(&f.app.queue.jobs[0].plan)
        .unwrap();
    drop(loaded);
    f.app =
        Browser::desktop(local, f._runtime.handle().clone()).with_state(Store::at(state.clone()));
    f.ctx = Context::new(Theme::light());
    f.settle();
    assert!(f.app.queue.jobs.is_empty() && f.app.state.records.len() == 1);
    assert!(f.app.server.as_ref().unwrap().current.session.is_none());
    f.app.server.as_mut().unwrap().current.target = host.target;
    f.click(1058., 108.);
    f.wait_for(|b| b.panels[1].ready());
    assert!(f.app.queue.jobs.is_empty() && !data.join("input.toml").exists());
    f.click(263., 28.);
    f.click(283., 202.);
    assert_eq!(f.app.queue.jobs.len(), 1);
    f.wait_for(|b| !b.queue.busy());
    assert_eq!(std::fs::read(data.join("input.toml")).unwrap(), b"n = 42\n");
    assert!(f.app.state.records.is_empty());
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires local OpenSSH"]
fn reconnect_restores_only_the_matching_endpoint() {
    use crate::state::Store;
    let (remote, mut f) = sftp_browser();
    let state = f.dir.path().join("nav");
    let home = remote.path().join("data");
    let deep = home.join("archive");
    std::fs::create_dir(&deep).unwrap();
    f.app = f.app.with_state(Store::at(state.clone()));
    f.edit_path("archive");
    f.key(Key::Enter);
    assert_eq!(f.app.panels[1].path(), deep);
    f.app.panels[1].favorites.push(deep.clone());
    let browser = Browser::desktop(f.dir.path().join("本机"), f._runtime.handle().clone());
    let config = remote.path().join("client.conf");
    f.app = browser;
    let mut loaded = Store::at(state).unwrap();
    assert_eq!(loaded.settings.hosts.len(), 1);
    // Test-only ssh -F override is intentionally absent from the on-disk identity.
    loaded.settings.hosts[0].0.target.config = Some(config.clone());
    f.app = f.app.with_state(Ok(loaded));
    f.ctx = Context::new(Theme::light());
    f.settle();
    let server = f.app.server.as_mut().unwrap();
    assert_eq!(server.current.target.host, "fixture");
    assert!(server.current.session.is_none());
    server.current.target.config = Some(config);
    f.click(1058., 108.);
    f.wait_for(|b| b.panels[1].ready());
    assert_eq!(f.app.panels[1].path(), deep);
    assert_eq!(f.app.panels[1].favorites, [deep]);
    assert_eq!(f.app.panels[1].back, [home]);
    assert!(f.app.panels[0].favorites.is_empty());
}

fn hosts_fixture() -> Fixture {
    let mut f = Fixture::new();
    let root = f.dir.path();
    let ssh = root.join(".ssh");
    std::fs::create_dir(&ssh).unwrap();
    std::fs::write(
        ssh.join("config"),
        "Host ws2 ws3\n  HostName example.invalid\n  IdentityFile private-key\nHost *\n",
    )
    .unwrap();
    f.app = Browser::desktop(root.join("本机"), f._runtime.handle().clone())
        .with_profiles(Some(root.join("config")));
    f.app.server.as_mut().unwrap().hosts.ssh_dir = Some(ssh);
    f.screen = Offscreen::with_fonts(1100., 680., 1., &f.app.fonts()).unwrap();
    f.ctx = Context::new(Theme::dark().with_accent(cpui::Color::hex(0x62d4cb)));
    f.settle();
    f
}

#[test]
fn import_can_be_cancelled_and_saves_only_checked_aliases() {
    let mut f = hosts_fixture();
    let config = f.dir.path().join("config/servers.json");
    assert!(!config.exists());
    f.click(732., 139.);
    f.wait_for(|b| !b.server.as_ref().unwrap().hosts.list_visible());
    f.click(613., 176.);
    f.click(729., 566.);
    assert!(!config.exists());
    f.click(728., 136.);
    f.wait_for(|b| !b.server.as_ref().unwrap().hosts.list_visible());
    f.click(612., 201.);
    f.click(646., 565.);
    f.wait_for(|b| b.server.as_ref().unwrap().hosts.prefs.servers.len() == 1);
    let server = f.app.server.as_ref().unwrap();
    assert!(server.current.session.is_none());
    assert_eq!(server.hosts.prefs.servers[0].target.host, "ws3");
    let text = std::fs::read_to_string(config).unwrap();
    assert!(
        !text.contains("ws2") && !text.contains("private-key") && !text.contains("example.invalid")
    );
}

#[test]
fn settings_override_history_and_can_be_cleared() {
    let mut f = hosts_fixture();
    let root = f.dir.path().to_path_buf();
    let config = root.join("config");
    let handle = f._runtime.handle().clone();
    f.click(1056., 66.);
    for (y, text) in [
        (161., "~/Project_A"),
        (225., "/data"),
        (359., "Noto Sans CJK SC"),
    ] {
        f.click(680., y);
        f.ctx.input.text.push_str(text);
        f.frame();
    }
    f.click(634., 566.);
    f.wait_for(|b| b.server.as_ref().unwrap().hosts.list_visible());
    let prefs = crate::profiles::load(&config).unwrap();
    assert_eq!(prefs.local_start, "~/Project_A");
    assert_eq!(prefs.remote_start, "/data");
    assert_eq!(prefs.font_family, "Noto Sans CJK SC");
    let state = root.join("nav");
    let launch = || {
        Browser::desktop(root.join("本机"), handle.clone())
            .with_state(crate::state::Store::at(state.clone()))
            .with_profiles(Some(config.clone()))
    };
    f.app = launch();
    f.settle();
    assert_eq!(f.app.panels[0].path(), root.join("本机/Project_A"));
    f.edit_path("empty");
    f.key(Key::Enter);
    assert_eq!(f.app.panels[0].path(), root.join("本机/Project_A/empty"));
    f.app = Browser::desktop(root.clone(), handle.clone());
    f.app = launch();
    f.settle();
    assert_eq!(f.app.panels[0].path(), root.join("本机/Project_A"));
    let mut p = prefs.clone();
    p.local_start = "/no-such-q-scp-start-directory".into();
    crate::profiles::save(&config, &prefs, &p).unwrap();
    f.app = Browser::desktop(root.clone(), handle.clone());
    f.app = launch();
    f.settle();
    assert!(f.app.panels[0].error.is_some() && f.app.panels[0].listing.is_none());
    f.click(31., 97.);
    assert_eq!(f.app.panels[0].path(), root.join("本机"));
}

#[cfg(target_os = "linux")]
fn test_profile(tmp: &tempfile::TempDir, alias: &str, path: &str) -> crate::profiles::Profile {
    let conf = tmp.path().join("client.conf");
    let cfg = std::fs::read_to_string(&conf).unwrap().replace(
        "Host fixture",
        &format!("Host {alias}\n    HostName fixture"),
    );
    std::fs::write(&conf, cfg).unwrap();
    std::fs::create_dir_all(tmp.path().join("data/global")).unwrap();
    std::fs::create_dir_all(tmp.path().join("data/alternate")).unwrap();
    crate::profiles::Profile {
        target: crate::remote::Target {
            host: alias.into(),
            port: String::new(),
            config: Some(conf),
        },
        group: "计算服务器".into(),
        start: path.into(),
        ..Default::default()
    }
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires OpenSSH and non-root account"]
fn two_live_tabs_keep_independent_directories_and_transfers() {
    let mut f = hosts_fixture();
    let a = crate::support::fixture(true, true).unwrap();
    let b = crate::support::fixture(true, true).unwrap();
    let global = a.path().join("data/global");
    let alternate = b.path().join("data/alternate");
    std::fs::create_dir_all(global.join("child")).unwrap();
    std::fs::write(global.join("child/input.toml"), b"old").unwrap();
    let server = f.app.server.as_mut().unwrap();
    server.hosts.prefs.remote_start = "~/global".into();
    server.hosts.prefs.servers = vec![
        test_profile(&a, "ws2", ""),
        test_profile(&b, "ws3", "~/alternate"),
    ];
    f.settle();
    f.click(700., 216.);
    f.wait_for(|b| b.panels[1].ready());
    assert_eq!(f.app.panels[1].path(), global);
    let Endpoint::Remote(id1) = f.app.panels[1].endpoint else {
        panic!()
    };
    f.edit_path("child");
    f.key(Key::Enter);
    f.key(Key::SelectAll);
    assert_eq!(f.app.panels[1].selected.len(), 1);
    f.click(84., 243.);
    f.key(Key::F5);
    f.wait_for(|b| {
        b.queue
            .jobs
            .first()
            .is_some_and(|j| j.progress().conflict.is_some())
    });
    f.click(635., 64.);
    assert!(matches!(f.app.panels[1].endpoint, Endpoint::Disconnected));
    f.click(921., 240.);
    f.wait_for(|b| b.panels[1].ready());
    assert_eq!(f.app.panels[1].path(), alternate);
    let Endpoint::Remote(id2) = f.app.panels[1].endpoint else {
        panic!()
    };
    assert_ne!(id1, id2);
    f.app.queue.jobs[0].answer(crate::transfer::Decision::Replace);
    f.wait_for(|b| !b.queue.busy());
    assert_eq!(
        std::fs::read(global.join("child/input.toml")).unwrap(),
        b"n = 42\n"
    );
    assert!(!alternate.join("input.toml").exists());
    f.click(699., 65.);
    f.wait_for(|b| b.panels[1].path() == global.join("child") && b.panels[1].ready());
    assert!(matches!(f.app.panels[1].endpoint,Endpoint::Remote(id) if id==id1));
    assert_eq!(f.app.panels[1].selected.len(), 1);
    f.click(635., 64.);
    f.click(925., 245.);
    f.wait_for(|b| matches!(b.panels[1].endpoint,Endpoint::Remote(id) if id==id2));
    assert_eq!(f.app.panels[1].path(), alternate);
    f.click(1054., 67.);
    assert!(f.app.server.as_ref().unwrap().current.session.is_none());
    f.click(699., 65.);
    assert!(matches!(f.app.panels[1].endpoint,Endpoint::Remote(id) if id==id1));
    f.ctx.input.push_shortcut(Shortcut::command('r'));
    f.settle();
    assert!(f.app.panels[1].ready());
}

#[test]
fn server_card_can_be_created_edited_and_removed_without_connecting() {
    let mut f = hosts_fixture();
    f.click(639., 136.);
    for (y, text) in [(158., "计算节点"), (218., "worker"), (337., "/data")] {
        f.click(690., y);
        f.ctx.input.text.push_str(text);
        f.frame();
    }
    f.click(628., 566.);
    f.wait_for(|b| b.server.as_ref().unwrap().hosts.prefs.servers.len() == 1);
    let profile = &f.app.server.as_ref().unwrap().hosts.prefs.servers[0];
    assert_eq!(profile.name, "计算节点");
    assert_eq!(profile.target.host, "worker");
    assert_eq!(profile.start, "/data");
    f.click(808., 237.);
    assert!(!f.app.server.as_ref().unwrap().hosts.list_visible());
    f.click(680., 338.);
    f.key(Key::SelectAll);
    f.ctx.input.text.push_str("~/jobs");
    f.frame();
    f.click(627., 568.);
    f.wait_for(|b| b.server.as_ref().unwrap().hosts.list_visible());
    assert_eq!(
        f.app.server.as_ref().unwrap().hosts.prefs.servers[0].start,
        "~/jobs"
    );
    f.click(808., 237.);
    f.click(1060., 566.);
    f.click(1060., 566.);
    f.wait_for(|b| b.server.as_ref().unwrap().hosts.prefs.servers.is_empty());
    assert!(f.app.server.as_ref().unwrap().current.session.is_none());
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires OpenSSH and non-root account"]
fn unavailable_server_default_requires_explicit_return_to_login_directory() {
    let mut f = hosts_fixture();
    let temp = crate::support::fixture(true, true).unwrap();
    let server = f.app.server.as_mut().unwrap();
    server
        .hosts
        .prefs
        .servers
        .push(test_profile(&temp, "ws2", "~/nonexistent"));
    f.settle();
    f.click(700., 220.);
    f.wait_for(|b| b.panels[1].error.is_some());
    assert!(!f.app.panels[1].ready());
    assert!(f.app.panels[1].listing.is_none());
    f.click(625., 129.);
    f.wait_for(|b| b.panels[1].ready());
    assert_eq!(f.app.panels[1].path(), temp.path().join("data"));
}

#[test]
fn composition_and_path_editing_cannot_trigger_copy_or_an_early_jump() {
    let mut f = Fixture::new();
    let target = f.dir.path().join("服务器");
    std::fs::create_dir(target.join("实验数据")).unwrap();
    f.ctx.input.push_shortcut(Shortcut::command('a'));
    f.settle();
    assert_eq!(f.app.panels[0].selected.len(), 2);
    f.key(Key::Tab);
    f.ctx.input.push_shortcut(Shortcut::command('l'));
    f.frame();
    let before = f.app.panels[1].sequence();
    f.ctx.input.preedit = "shi yan".into();
    f.ctx.input.preedit_cursor = Some((0, 3));
    for key in [Key::Tab, Key::Enter, Key::F5, Key::Escape] {
        f.key(key);
    }
    assert_eq!(f.app.panels[1].sequence(), before);
    assert_eq!(f.app.active, 1);
    f.ctx.input.preedit.clear();
    f.ctx.input.preedit_cursor = None;
    f.ctx.input.text.push_str("/实验数据");
    f.frame();
    assert_eq!(f.app.panels[1].address, "/实验数据");
    f.ctx.input.push_shortcut(Shortcut::command('a'));
    f.key(Key::F5);
    assert!(f.app.panels[1].selected.is_empty());
    f.key(Key::Enter);
    assert_eq!(f.app.panels[1].path(), std::path::Path::new("/实验数据"));
    assert_eq!(f.app.panels[0].selected.len(), 2);
    assert!(!target.join("input.toml").exists());
    assert!(!target.join("实验数据/input.toml").exists());
}

#[test]
fn high_dpi_multiselect_and_drag_use_logical_rows() {
    let mut f = Fixture::new();
    f.screen = Offscreen::with_fonts(1100., 680., 2., &f.app.fonts()).unwrap();
    f.settle();
    f.click(80., 211.);
    f.ctx.input.command = true;
    f.click(80., 243.);
    f.ctx.input.command = false;
    assert_eq!(f.app.panels[0].selected.len(), 2);
    f.drag_to((80., 243.), (640., 211.));
    let dir = f.dir.path().join("服务器/archive");
    assert!(dir.join("input.toml").is_file());
    assert!(dir.join("Project_A/empty").is_dir());
}

#[test]
fn switching_displays_during_drag_requires_a_fresh_drop() {
    let mut f = Fixture::new();
    f.ctx.input.pointer = Some((80., 243.));
    f.ctx.input.down = true;
    f.ctx.input.pressed = true;
    f.frame();
    f.ctx.input.pointer = Some((640., 211.));
    f.frame();
    f.frame();
    assert!(f.app.drag.is_some());
    f.screen = Offscreen::new(1100., 680., 2.).unwrap();
    f.frame();
    f.ctx.input.down = false;
    f.ctx.input.released = true;
    f.settle();
    assert!(!f.dir.path().join("服务器/archive/input.toml").exists());
    assert!(f.app.status.contains("重新拖动"), "{}", f.app.status);
    f.drag_to((80., 243.), (640., 211.));
    assert!(f.dir.path().join("服务器/archive/input.toml").is_file());
}

#[test]
fn precise_scroll_and_display_change_keep_selection_and_first_visible_row() {
    let mut f = Fixture::new();
    let dir = f.dir.path().join("本机");
    for i in 0..200 {
        std::fs::write(dir.join(format!("row-{i:03}")), b"").unwrap();
    }
    f.ctx.input.push_shortcut(Shortcut::command('r'));
    f.settle();
    f.click(80., 243.);
    f.ctx.input.shift = true;
    f.click(80., 307.);
    f.ctx.input.shift = false;
    let selected = f.app.panels[0].selected.clone();
    assert_eq!(selected.len(), 3);
    f.ctx.input.pointer = Some((80., 300.));
    for i in 0..12 {
        f.ctx.input.scroll_notches = false;
        f.ctx.input.scroll_began = i == 0;
        f.ctx.input.scroll_ended = i == 11;
        f.ctx.input.scroll = 24.5;
        f.frame();
    }
    f.settle();
    let row = f.app.panels[0].scroll.0;
    assert!(row > 0);
    for scale in [2., 1.25, 1.] {
        f.screen = Offscreen::new(1100., 680., scale).unwrap();
        f.settle();
        assert_eq!(f.app.panels[0].selected, selected);
        assert_eq!(f.app.panels[0].scroll.0, row);
    }
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires local OpenSSH"]
fn closing_a_tab_defers_to_its_active_tasks_and_never_quits() {
    let (remote, mut f) = sftp_browser();
    let dst = remote.path().join("data/input.toml");
    std::fs::write(&dst, b"old").unwrap();
    f.click(90., 243.);
    f.key(Key::F5);
    f.wait_for(|b| {
        b.queue
            .jobs
            .first()
            .is_some_and(|j| j.progress().conflict.is_some())
    });
    f.ctx.input.push_shortcut(Shortcut::command('w'));
    f.settle();
    assert!(f.app.server.as_ref().unwrap().current.disconnect_requested);
    assert!(f.app.exit == Exit::Open);
    assert!(f.app.queue.busy());
    assert_eq!(std::fs::read(&dst).unwrap(), b"old");
    f.app.queue.jobs[0].answer(crate::transfer::Decision::Skip);
    f.wait_for(|b| b.server.as_ref().unwrap().current.phase == Phase::Idle);
    assert!(matches!(f.app.panels[1].endpoint, Endpoint::Disconnected));
    assert!(!f.app.queue.busy());
    assert!(f.app.exit == Exit::Open);
    assert_eq!(std::fs::read(&dst).unwrap(), b"old");
}

#[test]
fn file_menu_keyboard_navigation_does_not_copy_or_steal_selection() {
    let mut f = Fixture::new();
    f.click(80., 243.);
    f.click(1060., 28.);
    f.key(Key::F5);
    assert!(!f.dir.path().join("服务器/input.toml").exists());
    f.key(Key::Down);
    f.key(Key::Down);
    f.key(Key::Enter);
    assert_eq!(f.app.panels[0].selected.len(), 2);
    assert!(!f.app.copying);
    assert!(!f.dir.path().join("服务器/input.toml").exists());
}

#[test]
fn explicit_upload_menu_entry_copies_only_the_selected_file() {
    let mut f = Fixture::new();
    f.click(80., 243.);
    f.click(1060., 28.);
    for _ in 0..5 {
        f.key(Key::Down);
    }
    f.key(Key::Enter);
    let remote = f.dir.path().join("服务器");
    assert_eq!(
        std::fs::read(remote.join("input.toml")).unwrap(),
        b"n = 42\n"
    );
    assert!(!remote.join("Project_A").exists());
}

#[test]
fn switch_language_and_restore_on_launch() {
    use crate::language::Language;
    // Language is shared by all workers. Isolate the switch from parallel tests.
    if std::env::var_os("Q_SCP_LANGUAGE_TEST").is_none() {
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "ui::tests::switch_language_and_restore_on_launch",
            ])
            .env("Q_SCP_LANGUAGE_TEST", "1")
            .status()
            .unwrap();
        assert!(result.success());
        return;
    }
    let mut f = hosts_fixture();
    let config = f.dir.path().join("config");
    let local = f.app.panels[0].path().to_owned();
    assert_eq!(Language::current(), Language::Chinese);
    f.click(1056., 66.);
    f.click(1046., 100.);
    assert_eq!(Language::current(), Language::Chinese);
    f.click(740., 566.);
    assert!(f.app.server.as_ref().unwrap().hosts.list_visible());
    assert_eq!(Language::current(), Language::Chinese);
    f.click(1056., 66.);
    f.click(1046., 100.);
    f.click(634., 566.);
    f.wait_for(|b| b.server.as_ref().unwrap().hosts.list_visible());
    assert_eq!(Language::current(), Language::English);
    assert_eq!(f.ctx.locale().ok, cpui::Locale::en().ok);
    assert_eq!(
        crate::profiles::load(&config).unwrap().language,
        Language::English
    );
    assert_eq!(f.app.panels[0].path(), local);
    assert_eq!(
        crate::remote::Failure::Disconnected.message(),
        "SSH disconnected. Reconnect to reload the directory."
    );
    assert_eq!(crate::transfer::Report::default().label(), "Complete");
    Language::Chinese.activate();
    f.app =
        Browser::desktop(local, f._runtime.handle().clone()).with_profiles(Some(config.clone()));
    f.settle();
    assert_eq!(Language::current(), Language::English);
    f.screen = Offscreen::with_fonts(760., 460., 1., &f.app.fonts()).unwrap();
    f.settle();
    assert_eq!(f.ctx.locale().ok, cpui::Locale::en().ok);
    f.screen = Offscreen::with_fonts(1100., 680., 1., &f.app.fonts()).unwrap();
    f.settle();
    f.click(1056., 66.);
    f.click(973., 100.);
    f.click(634., 566.);
    f.wait_for(|b| b.server.as_ref().unwrap().hosts.list_visible());
    assert_eq!(Language::current(), Language::Chinese);
    assert_eq!(
        crate::profiles::load(&config).unwrap().language,
        Language::Chinese
    );
}
