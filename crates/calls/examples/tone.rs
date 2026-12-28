//! Joins a call without audio devices, sends a tone and prints what it hears.
//! `tone <server url> <channel id> <hz> [seconds]`, the session token in `RUSTYMATTER_DEV_TOKEN`.

use rustymatter_calls::{CallConfig, CallUpdate, join};
use std::time::{Duration, Instant};

struct Log;
impl log::Log for Log {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.target().starts_with("rustymatter") || m.level() <= log::Level::Warn
    }
    fn log(&self, r: &log::Record) {
        if self.enabled(r.metadata()) {
            println!("[{}] {}", r.level(), r.args());
        }
    }
    fn flush(&self) {}
}

fn main() {
    let _ = log::set_logger(&Log).map(|()| log::set_max_level(log::LevelFilter::Debug));
    let args: Vec<String> = std::env::args().collect();
    let call = join(CallConfig {
        server_url: args[1].clone(),
        token: mm_api::SecretToken::new(std::env::var("RUSTYMATTER_DEV_TOKEN").expect("token")),
        channel_id: args[2].clone(),
        expected_post_id: String::new(),
        ice_servers: std::env::var("ICE_SERVERS").map(|v| v.split(',').map(str::to_string).collect()).unwrap_or_default(),
        input: None,
        output: None,
        test_tone: Some(args[3].parse().expect("hz")),
    })
    .expect("start");
    let end = Instant::now() + Duration::from_secs(args.get(4).and_then(|s| s.parse().ok()).unwrap_or(10));
    let updates = call.updates();
    call.set_muted(false);
    while Instant::now() < end {
        match updates.try_recv() {
            Ok(u) => {
                println!("{u:?}");
                if matches!(u, CallUpdate::Ended { .. }) {
                    return;
                }
            }
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
    drop(call);
    while let Ok(u) = updates.recv_blocking() {
        println!("{u:?}");
    }
}
