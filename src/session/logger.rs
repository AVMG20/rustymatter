//! Minimal stderr logger (the app had none, so every `log::warn!` was lost). Level from
//! `RUST_LOG` (`error|warn|info|debug|trace`, default `warn`); below `warn` only our own crates
//! log, so GPUI and friends stay quiet (`RUSTYMATTER_LOG_ALL=1` lets every crate log at that level,
//! e.g. to debug the Linux / Windows renderer). Installed by `session::init`; a no-op if a logger exists.

use log::{Level, LevelFilter, Log, Metadata, Record};
use std::io::Write as _;

struct StderrLogger {
    level: LevelFilter,
    all: bool,
}

const OURS: [&str; 5] = ["rustymatter", "mm_api", "rustymatter_store", "rustymatter_crypto", "rustymatter_markdown"];

impl Log for StderrLogger {
    fn enabled(&self, m: &Metadata) -> bool {
        m.level() <= self.level && (self.all || m.level() <= Level::Warn || OURS.iter().any(|p| m.target().starts_with(p)))
    }

    fn log(&self, r: &Record) {
        if !self.enabled(r.metadata()) {
            return;
        }
        let ts = jiff::Zoned::now().strftime("%H:%M:%S");
        let _ = writeln!(std::io::stderr().lock(), "{ts} {:5} {}: {}", r.level(), r.target(), r.args());
    }

    fn flush(&self) {}
}

pub(super) fn install() {
    let level = std::env::var("RUST_LOG")
        .ok()
        .and_then(|v| v.split(',').find(|p| !p.contains('=')).and_then(|l| l.trim().parse::<LevelFilter>().ok()))
        .unwrap_or(LevelFilter::Warn);
    if log::set_boxed_logger(Box::new(StderrLogger { level, all: std::env::var_os("RUSTYMATTER_LOG_ALL").is_some() })).is_ok() {
        log::set_max_level(level);
    }
}
