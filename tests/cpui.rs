//! Exercise the actual widgets and event routing, without a display server.
use cpui::{App, Context, Key, Offscreen, Rect, TableColumn, Theme, Ui, Waker};
use std::collections::BTreeSet;

#[derive(Default)]
struct Probe {
    selected: BTreeSet<usize>,
    rows: Vec<usize>,
    path: String,
    source: Rect,
    target: Rect,
    dropped: Option<u32>,
}

impl App for Probe {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        ui.text_input(&mut self.path).autofocus();
        ui.row().gap(20).children(|ui| {
            let source = ui.button("源").response();
            self.source = source.rect();
            ui.drag_source(&source, || 42u32);
            let target = ui.button("目标").response();
            self.target = target.rect();
            if let Some(value) = ui.drop_target::<u32>(&target).drop() {
                self.dropped = Some(value);
            }
        });
        self.rows.clear();
        ui.table(&[TableColumn::new("名称")], 100_000)
            .selection(&mut self.selected)
            .h_fill()
            .show(|row, i| {
                self.rows.push(i);
                row.text(i);
            });
    }
}

#[test]
fn virtual_table_input_and_drag() {
    let mut app = Probe::default();
    let mut ctx = Context::new(Theme::light());
    let mut target = Offscreen::new(600., 400., 1.).unwrap();
    ctx.frame(&mut target, &mut app);
    ctx.input.preedit = "mu".into();
    ctx.frame(&mut target, &mut app);
    assert!(app.path.is_empty());
    ctx.input.preedit.clear();
    ctx.input.text.push_str("目录/测试");
    ctx.frame(&mut target, &mut app);
    assert_eq!(app.path, "目录/测试");
    assert!((1..40).contains(&app.rows.len()));
    let start = (app.source.x + 8., app.source.y + 8.);
    let end = (app.target.x + 8., app.target.y + 8.);
    for (point, press, release) in [
        (start, true, false),
        (end, false, false),
        (end, false, true),
    ] {
        ctx.input.pointer = Some(point);
        ctx.input.pressed = press;
        ctx.input.down = !release;
        ctx.input.released = release;
        ctx.frame(&mut target, &mut app);
    }
    assert_eq!(app.dropped, Some(42));
    ctx.input.pointer = Some((80., 155.));
    ctx.input.pressed = true;
    ctx.input.down = true;
    ctx.frame(&mut target, &mut app);
    ctx.input.down = false;
    ctx.input.released = true;
    ctx.frame(&mut target, &mut app);
    assert_eq!(app.selected.len(), 1);
    ctx.input.shift = true;
    ctx.input.push_key(Key::Down);
    ctx.frame(&mut target, &mut app);
    assert_eq!(app.selected.len(), 2);
    ctx.input.scroll = 3200.;
    ctx.frame(&mut target, &mut app);
    assert!(app.rows[0] > 0 && app.rows.len() < 40);
}

#[test]
fn background_waker() {
    let (tx, rx) = std::sync::mpsc::channel();
    let wake = Waker::new(move || tx.send(()).unwrap());
    std::thread::spawn(move || wake.wake()).join().unwrap();
    rx.try_recv().unwrap();
}
