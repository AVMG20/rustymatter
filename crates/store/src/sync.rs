//! Initial sync / catch-up fetch (blocking; run it on a background thread). Independent
//! requests run in parallel on scoped threads.

use crate::reduce::SyncData;
use mm_api::models::*;
use mm_api::{ApiError, ApiResult, Client};
use std::collections::HashMap;

/// Initial sync / catch-up. Runs on a background thread; independent requests in parallel.
pub fn fetch(c: &Client, full: bool) -> ApiResult<SyncData> {
    fn join<T>(h: std::thread::ScopedJoinHandle<'_, ApiResult<T>>) -> ApiResult<T> {
        h.join().unwrap_or_else(|_| Err(ApiError::Io("sync worker panicked".into())))
    }
    let me = c.me()?;
    let (config, teams, unreads, channels, members, prefs, emoji) = std::thread::scope(|s| {
        let config = s.spawn(|| c.client_config());
        let teams = s.spawn(|| c.my_teams());
        let unreads = s.spawn(|| c.my_team_unreads());
        let channels = s.spawn(|| c.all_my_channels());
        let members = s.spawn(|| {
            let mut all = Vec::new();
            for page in 0..100 {
                let batch = c.all_my_channel_members(page, 200)?;
                let n = batch.len();
                all.extend(batch);
                if n < 200 {
                    break;
                }
            }
            Ok(all)
        });
        let prefs = s.spawn(|| c.preferences());
        let emoji = s.spawn(move || {
            if !full {
                return Ok(None);
            }
            let mut all = Vec::new();
            for page in 0..25 {
                match c.custom_emoji(page, 200) {
                    Ok(batch) => {
                        let n = batch.len();
                        all.extend(batch);
                        if n < 200 {
                            break;
                        }
                    }
                    // Custom emoji disabled → 501.
                    Err(e) if !e.is_network() && !e.is_auth() => break,
                    Err(e) => return Err(e),
                }
            }
            Ok(Some(all))
        });
        (join(config), join(teams), join(unreads), join(channels), join(members), join(prefs), join(emoji))
    });
    let config = config?;
    let teams = teams?;
    let channels = channels?;
    let members = members?;
    let prefs = prefs?;
    let me_id = me.id.clone();
    // DM peers and GMs.
    let mut peers: Vec<Id> = Vec::new();
    let mut gms: Vec<(i64, Id)> = Vec::new();
    for ch in &channels {
        match ch.kind {
            ChannelType::Direct => {
                for part in ch.name.split("__") {
                    if part != me_id && !peers.contains(&part.to_string()) {
                        peers.push(part.to_string());
                    }
                }
            }
            ChannelType::Group => gms.push((ch.last_post_at, ch.id.clone())),
            _ => {}
        }
    }
    gms.sort_by(|a, b| b.cmp(a));
    let gm_ids: Vec<Id> = gms.into_iter().take(200).map(|(_, id)| id).collect();
    let crt = config.collapsed_threads() != "disabled";
    let team_ids: Vec<Id> = teams.iter().map(|t| t.id.clone()).collect();
    let (categories, users, statuses, gm_members, thread_totals) = std::thread::scope(|s| {
        let cats: Vec<_> =
            team_ids.iter().map(|t| (t.clone(), s.spawn(move || c.categories(t)))).collect();
        let users = s.spawn(|| {
            let mut out = Vec::new();
            for chunk in peers.chunks(100) {
                out.extend(c.users_by_ids(chunk)?);
            }
            Ok(out)
        });
        let statuses = s.spawn(|| {
            let mut ids = peers.clone();
            ids.push(me_id.clone());
            let mut out = Vec::new();
            for chunk in ids.chunks(100) {
                out.extend(c.statuses_by_ids(chunk)?);
            }
            Ok(out)
        });
        let gm = s.spawn(|| {
            if gm_ids.is_empty() {
                return Ok(HashMap::new());
            }
            let v = c.raw_json("POST", "/users/group_channels", Some(&serde_json::json!(gm_ids)))?;
            Ok(serde_json::from_value::<HashMap<Id, Vec<User>>>(v).unwrap_or_default())
        });
        let totals: Vec<_> = if crt {
            team_ids.iter().map(|t| (t.clone(), s.spawn(move || c.user_thread_totals(t)))).collect()
        } else {
            Vec::new()
        };
        let mut categories: Vec<(Id, SidebarCategories)> = Vec::new();
        for (t, h) in cats {
            if let Ok(cats) = join(h) {
                categories.push((t, cats));
            }
        }
        let mut thread_totals: Vec<(Id, UserThreads)> = Vec::new();
        for (t, h) in totals {
            if let Ok(tt) = join(h) {
                thread_totals.push((t, tt));
            }
        }
        (categories, join(users), join(statuses), join(gm), thread_totals)
    });
    Ok(SyncData {
        me: Some(me),
        config: Some(config),
        teams: Some(teams),
        team_unreads: unreads.ok(),
        channels: Some(channels),
        members: Some(members),
        categories,
        prefs: Some(prefs),
        users: users?,
        statuses: statuses.unwrap_or_default(),
        custom_emoji: emoji.ok().flatten(),
        gm_members: gm_members.unwrap_or_default(),
        thread_totals,
    })
}

