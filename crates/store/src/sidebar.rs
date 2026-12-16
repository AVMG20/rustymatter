//! Sidebar sections (DESIGN.md §5.3): categories, sorting, DM visibility, unread filters.

use crate::state::*;
use mm_api::models::*;
use std::collections::HashSet;

pub const UNREADS_CATEGORY: &str = "unreads";

impl ServerState {
    /// Team whose categories describe DMs / Home (the selected or last team, else the first).
    pub fn home_team(&self) -> Option<&str> {
        self.selected_team
            .as_deref()
            .or(self.server.last_team_id.as_deref())
            .filter(|t| self.categories.contains_key(*t))
            .or_else(|| self.teams.iter().map(|t| t.id.as_str()).find(|t| self.categories.contains_key(*t)))
    }

    fn channel_visible(&self, id: &str, filter: &SidebarFilter) -> bool {
        if filter.active_channel.as_deref() == Some(id) {
            return self.channels.contains_key(id);
        }
        let Some(ch) = self.channels.get(id) else { return false };
        if !self.members.contains_key(id) || ch.delete_at > 0 {
            return false;
        }
        match ch.kind {
            ChannelType::Direct => {
                let peer = self.dm_peer_id(id).unwrap_or("");
                if self.users.get(peer).is_some_and(|u| u.delete_at > 0) && !self.unread(id).is_unread {
                    return false;
                }
                self.prefs.dm_visible(peer).unwrap_or(true) || self.unread(id).is_unread
            }
            ChannelType::Group => self.prefs.gm_visible(id).unwrap_or(true) || self.unread(id).is_unread,
            _ => true,
        }
    }

    fn sort_rows(&self, rows: &mut [Id], sorting: &str, dm_category: bool) {
        let sorting = if sorting.is_empty() && dm_category { "recent" } else { sorting };
        match sorting {
            "alpha" => rows.sort_by_cached_key(|id| self.channel_name(id).to_lowercase()),
            "recent" => rows.sort_by_key(|id| {
                let ch = self.channels.get(id);
                let at = ch.map(|c| if self.crt_enabled() { c.last_root_post_at.max(c.create_at) } else { c.last_post_at.max(c.create_at) });
                std::cmp::Reverse(at.unwrap_or(0))
            }),
            _ => {}
        }
    }

    fn build_section(&self, cat: &SidebarCategory, ids: Vec<Id>, filter: &SidebarFilter) -> SidebarSection {
        let dm = cat.kind == "direct_messages";
        let mut rows: Vec<Id> = ids.into_iter().filter(|id| self.channel_visible(id, filter)).collect();
        self.sort_rows(&mut rows, &cat.sorting, dm);
        if dm {
            let limit = self.prefs.dm_limit();
            if rows.len() > limit {
                let keep: HashSet<Id> = rows
                    .iter()
                    .enumerate()
                    .filter(|(i, id)| {
                        *i < limit || self.unread(id).is_unread || filter.active_channel.as_deref() == Some(id.as_str())
                    })
                    .map(|(_, id)| id.clone())
                    .collect();
                rows.retain(|id| keep.contains(id));
            }
        }
        let total = rows.len();
        // The DM section can't be collapsed (its header has no chevron): a collapsed state saved
        // by another client or an older version is ignored.
        if (cat.collapsed && !dm) || filter.unreads_only {
            rows.retain(|id| self.unread(id).is_unread || filter.active_channel.as_deref() == Some(id.as_str()));
        }
        SidebarSection { category: cat.clone(), rows, total }
    }

    /// Sidebar sections for a team (`None` = Home: DMs + GMs only).
    pub fn sidebar(&self, team_id: Option<&str>, filter: SidebarFilter) -> Vec<SidebarSection> {
        let mut sections = match team_id {
            Some(team) => self.team_sections(team, &filter),
            None => self.home_sections(&filter),
        };
        if filter.unreads_first {
            let mut unread_rows = Vec::new();
            for s in sections.iter_mut() {
                s.rows.retain(|id| {
                    if self.unread(id).is_unread {
                        unread_rows.push(id.clone());
                        false
                    } else {
                        true
                    }
                });
            }
            unread_rows.sort_by_key(|id| {
                std::cmp::Reverse(self.channels.get(id).map(|c| c.last_post_at).unwrap_or(0))
            });
            if !unread_rows.is_empty() {
                let total = unread_rows.len();
                sections.insert(
                    0,
                    SidebarSection {
                        category: SidebarCategory {
                            id: UNREADS_CATEGORY.into(),
                            kind: UNREADS_CATEGORY.into(),
                            display_name: "Unreads".into(),
                            team_id: team_id.unwrap_or("").into(),
                            ..Default::default()
                        },
                        rows: unread_rows,
                        total,
                    },
                );
            }
        }
        if filter.unreads_only {
            sections.retain(|s| !s.rows.is_empty());
        }
        sections
    }

    fn team_sections(&self, team: &str, filter: &SidebarFilter) -> Vec<SidebarSection> {
        let in_team = |id: &Id| self.channels.get(id).is_some_and(|c| c.team_id == team && !c.kind.is_dm_or_gm());
        let Some(cats) = self.categories.get(team) else {
            // Categories not loaded yet: one synthetic "Channels" section.
            let ids: Vec<Id> = self.channels.keys().filter(|id| in_team(id)).cloned().collect();
            let cat = SidebarCategory {
                id: format!("channels_{team}"),
                team_id: team.into(),
                kind: "channels".into(),
                display_name: "Channels".into(),
                sorting: "alpha".into(),
                ..Default::default()
            };
            return vec![self.build_section(&cat, ids, filter)];
        };
        let mut placed: HashSet<Id> = HashSet::new();
        let mut out = Vec::new();
        for cat in cats {
            if cat.kind == "direct_messages" {
                continue;
            }
            let ids: Vec<Id> = cat.channel_ids.iter().filter(|id| in_team(id)).cloned().collect();
            placed.extend(ids.iter().cloned());
            out.push(self.build_section(cat, ids, filter));
        }
        // Channels the categories do not know yet (just joined) go to "Channels".
        let mut stray: Vec<Id> = self.channels.keys().filter(|id| in_team(id) && !placed.contains(*id)).cloned().collect();
        if !stray.is_empty() {
            stray.sort();
            if let Some(s) = out.iter_mut().find(|s| s.category.kind == "channels") {
                let cat = s.category.clone();
                let mut ids = cat.channel_ids.iter().filter(|id| in_team(id)).cloned().collect::<Vec<_>>();
                ids.extend(stray);
                *s = self.build_section(&cat, ids, filter);
            }
        }
        out.retain(|s| s.category.kind != "favorites" || s.total > 0);
        out
    }

    fn home_sections(&self, filter: &SidebarFilter) -> Vec<SidebarSection> {
        let dm_ids: Vec<Id> =
            self.channels.values().filter(|c| c.kind.is_dm_or_gm()).map(|c| c.id.clone()).collect();
        let cats = self.home_team().and_then(|t| self.categories.get(t));
        let mut out = Vec::new();
        let mut placed: HashSet<Id> = HashSet::new();
        if let Some(cats) = cats {
            for cat in cats {
                let ids: Vec<Id> = match cat.kind.as_str() {
                    "direct_messages" => continue,
                    _ => cat.channel_ids.iter().filter(|id| dm_ids.contains(id)).cloned().collect(),
                };
                if ids.is_empty() {
                    continue;
                }
                placed.extend(ids.iter().cloned());
                out.push(self.build_section(cat, ids, filter));
            }
        }
        let dm_cat = cats
            .and_then(|c| c.iter().find(|c| c.kind == "direct_messages").cloned())
            .unwrap_or_else(|| SidebarCategory {
                id: "direct_messages".into(),
                kind: "direct_messages".into(),
                display_name: "Direct messages".into(),
                sorting: "recent".into(),
                ..Default::default()
            });
        let rest: Vec<Id> = dm_ids.into_iter().filter(|id| !placed.contains(id)).collect();
        out.push(self.build_section(&dm_cat, rest, filter));
        out
    }

    /// Category (of the channel's team, or the Home team for DMs) that contains the channel.
    pub fn category_of(&self, channel_id: &str) -> Option<&SidebarCategory> {
        let team = self.category_team_for(channel_id)?;
        self.categories.get(team)?.iter().find(|c| c.channel_ids.iter().any(|id| id == channel_id))
    }

    /// Team whose categories hold this channel.
    pub fn category_team_for(&self, channel_id: &str) -> Option<&str> {
        let ch = self.channels.get(channel_id)?;
        if ch.team_id.is_empty() { self.home_team() } else { Some(ch.team_id.as_str()) }
    }

    pub fn is_favorite(&self, channel_id: &str) -> bool {
        self.category_of(channel_id).is_some_and(|c| c.kind == "favorites")
    }
}
