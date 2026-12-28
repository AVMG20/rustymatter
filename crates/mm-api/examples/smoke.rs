//! Smoke test against a dev server: fetch me/teams/channels/posts, then listen on the WebSocket
//! for 10 s printing event names only.
//!
//!   MM_URL=http://127.0.0.1:8065 MM_TOKEN=$(scripts/dev-server.sh token alex) cargo run -p mm-api --example smoke
//!
//! Never prints the token or message text.
use mm_api::{Client, PostsQuery, SecretToken, SocketEvent};
use std::time::{Duration, Instant};

fn main() {
    let url = std::env::var("MM_URL").unwrap_or_else(|_| "http://127.0.0.1:8065".into());
    let token = match std::env::var("MM_TOKEN") {
        Ok(t) if !t.trim().is_empty() => SecretToken::new(t),
        _ => {
            eprintln!("set MM_TOKEN (e.g. $(scripts/dev-server.sh token alex))");
            std::process::exit(2);
        }
    };
    let client = Client::new(&url).with_token(token.clone());
    client.ping().expect("ping");
    let config = client.client_config().expect("config");
    println!("server: {} v{} crt={}", config.site_name(), config.version(), config.collapsed_threads());
    let me = client.me().expect("me");
    println!("me: @{} ({})", me.username, me.id);
    let teams = client.my_teams().expect("teams");
    println!("teams: {:?}", teams.iter().map(|t| &t.name).collect::<Vec<_>>());
    let channels = client.all_my_channels().expect("channels");
    println!("channels: {}", channels.len());
    let members = client.all_my_channel_members(0, 200).expect("members");
    println!("memberships: {}", members.len());
    for team in &teams {
        let cats = client.categories(&team.id).expect("categories");
        println!("team {}: {} categories, {} channels", team.name, cats.categories.len(), client.my_channels(&team.id).expect("team channels").len());
    }
    println!("preferences: {}", client.preferences().expect("prefs").len());
    if let Some(ch) = channels.iter().max_by_key(|c| c.total_msg_count) {
        let page = client.posts(&ch.id, &PostsQuery { per_page: 60, ..Default::default() }).expect("posts");
        println!("posts in ~{}: {} (prev: {})", ch.name, page.order.len(), !page.prev_post_id.is_empty());
    }
    let statuses = client.statuses_by_ids(&[me.id.clone()]).expect("statuses");
    println!("my status: {}", statuses.first().map(|s| s.status.as_str()).unwrap_or("?"));

    let socket = mm_api::ws::connect(&url, token, || {}).expect("socket thread");
    let events = socket.events();
    let until = Instant::now() + Duration::from_secs(10);
    while Instant::now() < until {
        match events.try_recv() {
            Ok(SocketEvent::Event(ev)) => println!("ws event: {}", ev.name()),
            Ok(SocketEvent::Connected { resumed, .. }) => println!("ws connected (resumed: {resumed})"),
            Ok(SocketEvent::Disconnected { reason, retry_in, attempt }) => {
                println!("ws disconnected: {reason} (attempt {attempt}, retry in {retry_in:?})")
            }
            Ok(SocketEvent::AuthFailed) => {
                println!("ws auth failed");
                break;
            }
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
    socket.close();
}
