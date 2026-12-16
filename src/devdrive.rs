//! Dev/test aid: drive the app with synthetic input over a Unix socket (`RUSTYMATTER_DRIVE=/tmp/rm.sock`).
//! Used by automated UI tests that cannot use the real mouse/keyboard. Off unless the variable is set.
//! Client: `scripts/drive.py <command>`; one command per line, one reply line (`ok …` / `err …`) each.
//! Coordinates are window points (= snapshot PNG pixels / 2 on a Retina display).
//!
//! Commands:
//!   click X Y [right] [double]   move X Y   down X Y   up X Y   drag X1 Y1 X2 Y2
//!   scroll X Y DY                (DY > 0 scrolls the content under X,Y toward the top/older)
//!   key KEYSTROKE…               e.g. `key cmd-k`, `key enter`, `key shift-enter`, `key escape`, `key up`
//!   type TEXT…                   types the text into the focused input (no newlines; use `key enter`)
//!   drop X Y PATH…               drops files on X,Y as if dragged from Finder
//!   resize W H   size   wait MS   quit
//!
//! Platforms: macOS and Linux (Unix socket). On Linux `cmd-` in `key` means `ctrl-`, as the
//! bindings do; forced frames for covered windows are macOS only. Not available on Windows.
use gpui::*;
#[cfg(unix)]
use std::io::{BufRead, BufReader, Write};
#[cfg(unix)]
use std::os::unix::net::UnixListener;
use std::path::PathBuf;

type Reply = std::sync::mpsc::Sender<String>;

/// A driven (QA) window counts as focused: several instances run at once and only one can be
/// key, so read state would otherwise depend on which tester acted last.
pub fn window_active(window: &Window) -> bool {
    static DRIVEN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    window.is_window_active() || *DRIVEN.get_or_init(|| std::env::var_os("RUSTYMATTER_DRIVE").is_some())
}

#[cfg(not(unix))]
pub fn init(_cx: &mut App) {
    if std::env::var_os("RUSTYMATTER_DRIVE").is_some() {
        log::warn!("devdrive: RUSTYMATTER_DRIVE needs a Unix socket (macOS / Linux)");
    }
}

#[cfg(unix)]
pub fn init(cx: &mut App) {
    let Ok(path) = std::env::var("RUSTYMATTER_DRIVE") else { return };
    let _ = std::fs::remove_file(&path);
    let listener = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => {
            log::error!("devdrive: cannot bind {path}: {e}");
            return;
        }
    };
    let (tx, rx) = async_channel::unbounded::<(String, Reply)>();
    std::thread::Builder::new()
        .name("devdrive".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let Ok(mut writer) = stream.try_clone() else { continue };
                for line in BufReader::new(stream).lines().map_while(Result::ok) {
                    let line = line.trim().to_string();
                    if line.is_empty() {
                        continue;
                    }
                    let (rtx, rrx) = std::sync::mpsc::channel();
                    if tx.send_blocking((line, rtx)).is_err() {
                        return;
                    }
                    let reply = rrx.recv().unwrap_or_else(|_| "err app gone".into());
                    if writeln!(writer, "{reply}").is_err() {
                        break;
                    }
                }
            }
        })
        .ok();
    cx.spawn(async move |cx| {
        while let Ok((line, reply)) = rx.recv().await {
            let wait = line.strip_prefix("wait ").and_then(|ms| ms.trim().parse::<u64>().ok());
            let mut hidden_view = None;
            let result = match wait {
                Some(_) => Ok(String::new()),
                None => cx.update(|cx| run(&line, cx)).map(|(out, view)| {
                    hidden_view = view;
                    out
                }),
            };
            let settle = wait.unwrap_or(150);
            cx.background_executor().timer(std::time::Duration::from_millis(settle)).await;
            if let Some(rest) = line.strip_prefix("drop ").filter(|_| result.is_ok()) {
                if let Some(view) = hidden_view.take().or_else(|| cx.update(hidden_active_view)) {
                    force_draw(view);
                }
                cx.background_executor().timer(std::time::Duration::from_millis(60)).await;
                let xy: Vec<&str> = rest.split_whitespace().take(2).collect();
                let submit = format!("drop-submit {}", xy.join(" "));
                if let Ok((_, view)) = cx.update(|cx| run(&submit, cx)) {
                    hidden_view = view;
                }
                cx.background_executor().timer(std::time::Duration::from_millis(150)).await;
            }
            if wait.is_some() {
                // Async results (network, timers) arrive during a wait: draw them too, or a covered
                // window's snapshot shows the state from before the wait.
                hidden_view = cx.update(hidden_active_view);
            }
            if let Some(view) = hidden_view {
                // Must run outside any `cx.update`: AppKit calls back into GPUI to draw.
                force_draw(view);
                cx.background_executor().timer(std::time::Duration::from_millis(60)).await;
            }
            reply
                .send(match result {
                    Ok(s) if s.is_empty() => "ok".to_string(),
                    Ok(s) => format!("ok {s}"),
                    Err(e) => format!("err {e:#}"),
                })
                .ok();
        }
    })
    .detach();
}

/// Returns the command output and, when the window is covered by another window, its NSView:
/// macOS pauses the display link of occluded windows, so the caller forces a frame
/// (several QA instances run on top of each other).
fn run(line: &str, cx: &mut App) -> anyhow::Result<(String, Option<usize>)> {
    let mut parts = line.splitn(2, ' ');
    let cmd = parts.next().unwrap_or("");
    // `type` keeps its text as given (`type  x` types " x"); everything else is trimmed.
    let raw = parts.next().unwrap_or("").trim_end_matches(['\n', '\r']);
    let rest = raw.trim();
    if cmd == "quit" {
        cx.quit();
        return Ok((String::new(), None));
    }
    let handle = cx.active_window().or_else(|| cx.windows().into_iter().next()).ok_or_else(|| anyhow::anyhow!("no window"))?;
    handle.update(cx, |_, window, cx| {
        let out = exec(cmd, if cmd == "type" { raw } else { rest }, window, cx)?;
        window.refresh();
        Ok((out, hidden_ns_view(window)))
    })?
}

/// The window's NSView for a forced frame after a `wait`: always, since a window AppKit counts as
/// visible can still be behind another one with its display link paused.
#[cfg(target_os = "macos")]
fn hidden_active_view(cx: &mut App) -> Option<usize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = cx.active_window().or_else(|| cx.windows().into_iter().next())?;
    handle
        .update(cx, |_, window, _| {
            window.refresh();
            match HasWindowHandle::window_handle(window).ok()?.as_raw() {
                RawWindowHandle::AppKit(h) => Some(h.ns_view.as_ptr() as usize),
                _ => None,
            }
        })
        .ok()
        .flatten()
}

#[cfg(target_os = "macos")]
fn hidden_ns_view(window: &Window) -> Option<usize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    if window.visibility() == WindowVisibility::Visible {
        return None;
    }
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::AppKit(h) => Some(h.ns_view.as_ptr() as usize),
        _ => None,
    }
}

/// Draws one frame now through the view's layer (`displayLayer:`), even while occluded.
#[cfg(target_os = "macos")]
fn force_draw(ns_view: usize) {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    unsafe {
        let view = ns_view as *mut AnyObject;
        let layer: *mut AnyObject = msg_send![view, layer];
        if !layer.is_null() {
            let _: () = msg_send![layer, setNeedsDisplay];
            let _: () = msg_send![layer, displayIfNeeded];
        }
    }
}

// Elsewhere covered windows keep drawing (X11 / Wayland have no occlusion pause like AppKit's
// display link): just ask for a frame.
#[cfg(not(target_os = "macos"))]
fn hidden_active_view(cx: &mut App) -> Option<usize> {
    if let Some(handle) = cx.active_window().or_else(|| cx.windows().into_iter().next()) {
        handle.update(cx, |_, window, _| window.refresh()).ok();
    }
    None
}

#[cfg(not(target_os = "macos"))]
fn hidden_ns_view(_window: &Window) -> Option<usize> {
    None
}

#[cfg(not(target_os = "macos"))]
fn force_draw(_view: usize) {}

fn nums(rest: &str) -> anyhow::Result<Vec<f32>> {
    rest.split_whitespace().take_while(|w| w.parse::<f32>().is_ok()).map(|w| Ok(w.parse::<f32>()?)).collect()
}

fn exec(cmd: &str, rest: &str, window: &mut Window, cx: &mut App) -> anyhow::Result<String> {
    let n = nums(rest)?;
    let at = |i: usize| -> anyhow::Result<Point<Pixels>> {
        match (n.get(i), n.get(i + 1)) {
            (Some(x), Some(y)) => Ok(point(px(*x), px(*y))),
            _ => anyhow::bail!("expected coordinates"),
        }
    };
    let flags: Vec<&str> = rest.split_whitespace().collect();
    let mv = |pos, pressed, window: &mut Window, cx: &mut App| {
        window.dispatch_event(PlatformInput::MouseMove(MouseMoveEvent { position: pos, pressed_button: pressed, modifiers: Modifiers::default() }), cx);
    };
    match cmd {
        "move" => mv(at(0)?, None, window, cx),
        "click" | "down" | "up" => {
            let pos = at(0)?;
            let button = if flags.contains(&"right") { MouseButton::Right } else { MouseButton::Left };
            let clicks = if flags.contains(&"double") { 2 } else { 1 };
            if cmd != "up" {
                mv(pos, None, window, cx);
            }
            for count in 1..=clicks {
                if cmd != "up" {
                    window.dispatch_event(
                        PlatformInput::MouseDown(MouseDownEvent { button, position: pos, modifiers: Modifiers::default(), click_count: count, first_mouse: false }),
                        cx,
                    );
                }
                if cmd != "down" {
                    window.dispatch_event(PlatformInput::MouseUp(MouseUpEvent { button, position: pos, modifiers: Modifiers::default(), click_count: count }), cx);
                }
            }
        }
        "drag" => {
            let (from, to) = (at(0)?, at(2)?);
            mv(from, None, window, cx);
            window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent { button: MouseButton::Left, position: from, modifiers: Modifiers::default(), click_count: 1, first_mouse: false }),
                cx,
            );
            for step in 1..=10 {
                let t = step as f32 / 10.;
                mv(point(from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t), Some(MouseButton::Left), window, cx);
            }
            window.dispatch_event(PlatformInput::MouseUp(MouseUpEvent { button: MouseButton::Left, position: to, modifiers: Modifiers::default(), click_count: 1 }), cx);
        }
        "scroll" => {
            let pos = at(0)?;
            let dy = *n.get(2).ok_or_else(|| anyhow::anyhow!("expected DY"))?;
            mv(pos, None, window, cx);
            window.dispatch_event(
                PlatformInput::Scroll(ScrollEvent { position: pos, delta: ScrollDelta::Pixels(point(px(0.), px(dy))), touch_phase: TouchPhase::Moved, ..Default::default() }),
                cx,
            );
        }
        "key" => {
            for ks in rest.split_whitespace() {
                // QA scripts say `cmd-k`; the bindings use ctrl off macOS.
                let ks = if cfg!(target_os = "macos") {
                    ks.to_string()
                } else {
                    crate::actions::ctrl_for_cmd(ks)
                };
                let parsed = Keystroke::parse_with_os(&ks, OperatingSystem::Mac).ok();
                let Some(keystroke) = parsed else { anyhow::bail!("bad keystroke {ks}") };
                window.dispatch_keystroke(keystroke, cx);
            }
        }
        "type" => {
            for ch in rest.chars() {
                let key = match ch {
                    ' ' => "space".to_string(),
                    c => c.to_lowercase().to_string(),
                };
                let modifiers = Modifiers { shift: ch.is_uppercase(), ..Default::default() };
                window.dispatch_keystroke(Keystroke { modifiers, key, key_char: Some(ch.to_string()) }, cx);
            }
        }
        "drop" => {
            let pos = at(0)?;
            let paths: Vec<PathBuf> = rest.split_whitespace().skip(2).map(PathBuf::from).collect();
            window.dispatch_event(PlatformInput::FileDrop(FileDropEvent::Entered { position: pos, paths: ExternalPaths(paths.into()) }), cx);
            window.dispatch_event(PlatformInput::FileDrop(FileDropEvent::Pending { position: pos }), cx);
        }
        // Second half of `drop`, sent by the command loop after a frame: drop targets often mount
        // only while a drag is active, like a real drag that paints frames before the drop.
        "drop-submit" => {
            let pos = at(0)?;
            window.dispatch_event(PlatformInput::FileDrop(FileDropEvent::Pending { position: pos }), cx);
            window.dispatch_event(PlatformInput::FileDrop(FileDropEvent::Submit { position: pos }), cx);
        }
        "resize" => {
            let (w, h) = (*n.first().unwrap_or(&1280.), *n.get(1).unwrap_or(&820.));
            window.resize(size(px(w), px(h)));
        }
        "size" => {
            let s = window.viewport_size();
            return Ok(format!("{} {}", f32::from(s.width), f32::from(s.height)));
        }
        other => anyhow::bail!("unknown command {other:?}"),
    }
    Ok(String::new())
}
