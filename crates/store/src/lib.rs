//! Pure data + logic for one Mattermost server: normalized state, reducers, sidebar/unread
//! computation, SQLite cache, Keychain tokens, disk cache. No GPUI.
pub mod cache;
pub mod db;
pub mod keychain;
pub mod recent_emoji;
pub mod reduce;
pub mod search;
pub mod sidebar;
pub mod state;
pub mod sync;

pub use db::{ArchiveQuery, Db, Snapshot};
pub use mm_api::SecretToken;
pub use mm_api::models::{self, Id};
pub use reduce::{PAGE_SIZE, Page, SyncData};
pub use state::*;

#[cfg(test)]
mod tests;
