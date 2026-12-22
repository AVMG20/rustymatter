//! Local search for autocomplete and the quick switcher.

use crate::state::*;
use mm_api::models::*;

/// A message text as find-in-page compares it: lowercase, runs of whitespace as one space.
pub fn find_text(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// Match quality of `q` (lowercase) against `text`: lower is better, None = no match.
pub fn match_rank(text: &str, q: &str) -> Option<u32> {
    if q.is_empty() {
        return Some(10);
    }
    let t = text.to_lowercase();
    if t == q {
        return Some(0);
    }
    if t.starts_with(q) {
        return Some(1);
    }
    // Word start ("bruno de" matches "de vries", "dev" matches "tidewater-dev").
    if t.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(q)) {
        return Some(2);
    }
    if t.contains(q) {
        return Some(4);
    }
    // Subsequence (fuzzy).
    let mut it = t.chars();
    if q.chars().all(|c| it.any(|x| x == c)) {
        return Some(7);
    }
    None
}

impl ServerState {
    /// Local user search for autocomplete / switcher (prefix + fuzzy, ranked). Members of
    /// `channel_id` (as far as known) rank first.
    pub fn search_users(&self, q: &str, channel_id: Option<&str>, limit: usize) -> Vec<Id> {
        let q = q.trim().trim_start_matches('@').to_lowercase();
        let members = channel_id.and_then(|c| self.channel_users.get(c));
        let mut hits: Vec<(u32, bool, String, &Id)> = Vec::new();
        for (id, u) in &self.users {
            if u.delete_at > 0 {
                continue;
            }
            let full = u.full_name();
            let rank = [
                match_rank(&u.username, &q),
                match_rank(&full, &q).map(|r| r + 1),
                match_rank(&u.nickname, &q).map(|r| r + 1),
                match_rank(&u.last_name, &q).map(|r| r + 1),
                self.local_nickname(id).and_then(|n| match_rank(n, &q)),
            ]
            .into_iter()
            .flatten()
            .min();
            let Some(rank) = rank else { continue };
            let member = members.is_some_and(|m| m.contains(id));
            hits.push((rank, !member, u.username.to_lowercase(), id));
        }
        hits.sort();
        hits.into_iter().take(limit).map(|(_, _, _, id)| id.clone()).collect()
    }

    /// Local channel search (`team_id` None = all teams + DMs/GMs). Only channels I am a member of.
    pub fn search_channels(&self, q: &str, team_id: Option<&str>, limit: usize) -> Vec<Id> {
        let q = q.trim().trim_start_matches('~').to_lowercase();
        let mut hits: Vec<(u32, std::cmp::Reverse<i64>, &Id)> = Vec::new();
        for (id, ch) in &self.channels {
            if !self.members.contains_key(id) || ch.delete_at > 0 {
                continue;
            }
            if let Some(t) = team_id {
                if !ch.kind.is_dm_or_gm() && ch.team_id != t {
                    continue;
                }
            }
            let name = self.channel_name(id);
            let mut rank = match_rank(&name, &q);
            if !ch.kind.is_dm_or_gm() {
                rank = rank.into_iter().chain(match_rank(&ch.name, &q).map(|r| r + 1)).min();
            } else if let Some(peer) = self.dm_peer(id) {
                // The name may be a local nickname: the real name and username match too.
                let real = self.local_nickname(&peer.id).map(|_| self.real_name(peer));
                rank = rank
                    .into_iter()
                    .chain(match_rank(&peer.username, &q))
                    .chain(real.and_then(|r| match_rank(&r, &q)))
                    .chain(match_rank(&peer.full_name(), &q).map(|r| r + 1))
                    .min();
            } else if ch.kind == ChannelType::Group {
                // GM titles may show local nicknames: match the members' real names too.
                for u in self.gm_members(id) {
                    let r = [match_rank(&u.username, &q), match_rank(&u.full_name(), &q)].into_iter().flatten().min();
                    rank = rank.into_iter().chain(r.map(|r| r + 1)).min();
                }
            }
            let Some(rank) = rank else { continue };
            hits.push((rank, std::cmp::Reverse(ch.last_post_at), id));
        }
        hits.sort();
        hits.into_iter().take(limit).map(|(_, _, id)| id.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranks() {
        assert_eq!(match_rank("Bruno", "bruno"), Some(0));
        assert_eq!(match_rank("brunovdb", "bru"), Some(1));
        assert_eq!(match_rank("tidewater-dev", "dev"), Some(2));
        assert_eq!(match_rank("random", "ndo"), Some(4));
        assert_eq!(match_rank("random", "rdm"), Some(7));
        assert_eq!(match_rank("random", "xyz"), None);
    }
}
