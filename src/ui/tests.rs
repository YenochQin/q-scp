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
