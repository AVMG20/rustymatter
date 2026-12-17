//! Frame timing for development, off unless `RUSTYMATTER_PERF=1` (with `RUST_LOG=info`). Logs one
//! line per frame (target `rustymatter::perf`): the CPU time from the shell's render to the end of
//! paint, the time spent rendering message-list rows and how many rows were rendered.
use std::cell::Cell;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use gpui::*;

pub fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("RUSTYMATTER_PERF").is_some_and(|v| v != "0"))
}

thread_local! {
    static FRAME_START: Cell<Option<Instant>> = const { Cell::new(None) };
    static LAST_FRAME_END: Cell<Option<Instant>> = const { Cell::new(None) };
    static ROWS: Cell<u32> = const { Cell::new(0) };
    static ROW_TIME: Cell<Duration> = const { Cell::new(Duration::ZERO) };
    static PANE_TIME: Cell<Duration> = const { Cell::new(Duration::ZERO) };
}

/// Called at the start of the root view's render.
pub fn frame_start() {
    if enabled() {
        FRAME_START.set(Some(Instant::now()));
        ROWS.set(0);
        ROW_TIME.set(Duration::ZERO);
        PANE_TIME.set(Duration::ZERO);
    }
}

/// Times one message-list row render.
pub fn row<R>(f: impl FnOnce() -> R) -> R {
    if !enabled() {
        return f();
    }
    let t = Instant::now();
    let r = f();
    ROW_TIME.set(ROW_TIME.get() + t.elapsed());
    ROWS.set(ROWS.get() + 1);
    r
}

/// Times a message pane's own render (not its rows, which render during layout) until dropped.
pub struct PaneTimer(Option<Instant>);
pub fn pane() -> PaneTimer {
    PaneTimer(enabled().then(Instant::now))
}
impl Drop for PaneTimer {
    fn drop(&mut self) {
        if let Some(t) = self.0 {
            PANE_TIME.set(PANE_TIME.get() + t.elapsed());
        }
    }
}

/// An element that paints last in the root and logs the frame.
pub fn frame_end(window: &Window) -> Option<AnyElement> {
    if !enabled() {
        return None;
    }
    let size = window.viewport_size();
    let (w, h) = (f32::from(size.width), f32::from(size.height));
    let active = window.is_window_active();
    Some(
        canvas(
            |_, _, _| Instant::now(),
            move |_, layout_done: Instant, _, _| {
                let now = Instant::now();
                let Some(start) = FRAME_START.get() else { return };
                let ms = |d: Duration| d.as_secs_f64() * 1000.;
                let gap = LAST_FRAME_END.get().map(|t| ms(start - t)).unwrap_or(0.);
                LAST_FRAME_END.set(Some(now));
                log::info!(
                    "frame {w}x{h} active={active} total={:.2}ms prepaint_end={:.2}ms paint={:.2}ms rows={} row_render={:.2}ms pane_render={:.2}ms idle_before={gap:.1}ms",
                    ms(now - start),
                    ms(layout_done - start),
                    ms(now - layout_done),
                    ROWS.get(),
                    ms(ROW_TIME.get()),
                    ms(PANE_TIME.get()),
                );
            },
        )
        .absolute()
        .size_0()
        .into_any_element(),
    )
}
