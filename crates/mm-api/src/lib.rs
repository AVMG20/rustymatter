//! Mattermost REST v4 client (blocking), WebSocket thread and serde models. No GPUI.
pub mod calls;
pub mod client;
pub mod models;
pub mod ws;

pub use client::{ApiError, ApiResult, Client, PostsQuery, SecretToken, enc, normalize_server_url};
pub use models::Id;
pub use ws::{ActionData, SocketEvent, SocketHandle};
