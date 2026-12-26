//! Standalone native CPUI smoke test. Does not open application state or SSH.
use cpui::{App, Color, Frame, Options, Rect, Ui};
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

struct Probe {
    painted: Rc<Cell<Option<Instant>>>,
}

impl App for Probe {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        ui.text("q-scp · CPUI");
        ui.custom_area(1, 200, 12);
        if self
            .painted
            .get()
            .is_some_and(|t| t.elapsed() >= Duration::from_millis(400))
        {
            ui.quit();
        } else {
            ui.request_repaint_after(Duration::from_millis(100));
        }
    }

    fn paint(&mut self, _: u32, frame: &mut Frame<'_>, rect: Rect) {
        if rect.w > 0. && rect.h > 0. {
            frame.rect(rect, Color::hex(0x126a74));
            if self.painted.get().is_none() {
                self.painted.set(Some(Instant::now()));
            }
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let painted = Rc::new(Cell::new(None));
    cpui::run(
        Options::new("q-scp CPUI probe").size(320, 160),
        Probe {
            painted: painted.clone(),
        },
    )?;
    if painted.get().is_none() {
        return Err("window exited before the first paint".into());
    }
    println!(
        "CPUI painted on {} {}",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    Ok(())
}
