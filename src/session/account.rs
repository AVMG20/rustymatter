//! Team membership, channel archiving, invitations and my profile; WebSocket follow-ups that need
//! a request (my DND end time, the archive system post).

use super::*;
use mm_api::models::{Status, WsEvent};

/// Work a WebSocket event needs after it was reduced into `state`.
pub(super) enum WsFollowUp {
    /// My status changed to DND elsewhere: the event has no end time, fetch it.
    MyStatus,
    /// A loaded channel was archived: catch up the "archived the channel" system post.
    CatchUp(Id),
    /// I left a team: move the selection off it.
    LeftTeam(Id),
}

impl Session {
    pub(super) fn ws_follow_up(&self, ev: &WsEvent) -> Option<WsFollowUp> {
        match ev {
            WsEvent::StatusChange { user_id, status } if *user_id == self.state.me && status == "dnd" => Some(WsFollowUp::MyStatus),
            WsEvent::ChannelDeleted { channel_id, .. } if self.state.timeline(channel_id).is_some_and(|t| t.loaded) => {
                Some(WsFollowUp::CatchUp(channel_id.clone()))
            }
            WsEvent::LeaveTeam { team_id, user_id } if *user_id == self.state.me => Some(WsFollowUp::LeftTeam(team_id.clone())),
            _ => None,
        }
    }

    pub(super) fn run_ws_follow_up(&mut self, f: WsFollowUp, cx: &mut Cx) {
        match f {
            WsFollowUp::MyStatus => {
                let me = self.state.me.clone();
                self.call(cx, move |c| c.status(&me), |s, r: mm_api::ApiResult<Status>, cx| {
                    if let Ok(st) = r {
                        let changes = s.state.set_statuses(&[st]);
                        s.apply(changes, cx);
                    }
                });
            }
            WsFollowUp::CatchUp(channel_id) => self.fetch_since(&channel_id, cx),
            WsFollowUp::LeftTeam(team_id) => self.left_team(&team_id, cx),
        }
    }

    /// Selection and last-team bookkeeping after leaving a team.
    fn left_team(&mut self, team_id: &str, cx: &mut Cx) {
        if self.state.server.last_team_id.as_deref() == Some(team_id) {
            self.state.server.last_team_id = None;
        }
        if self.state.selected_team.as_deref() == Some(team_id) {
            let next = self.state.teams.first().map(|t| t.id.clone());
            self.select_team(next, cx);
        }
    }

    /// Leaves a team (and all its channels): `DELETE /teams/{team}/members/{me}`. On success the
    /// team leaves the rail and its channels the sidebar (also when the `leave_team` event is
    /// late or lost).
    pub fn leave_team(&mut self, team_id: &str, cx: &mut Cx) -> Task<Result<()>> {
        let (team, me) = (team_id.to_string(), self.state.me.clone());
        let (t2, me2) = (team.clone(), me.clone());
        self.request(cx, move |c| c.leave_team(&t2, &me2), move |s, (), cx| {
            let changes = s.state.apply_ws(WsEvent::LeaveTeam { team_id: team.clone(), user_id: me }, now_ms());
            s.apply(changes, cx);
            s.left_team(&team, cx);
        })
    }

    /// Archives a channel (`DELETE /channels/{id}`). Afterwards `state.is_archived(id)` is true:
    /// the sidebar drops it unless it is open, and the composer is read-only. The server's
    /// "archived the channel" system post is fetched into a loaded timeline.
    pub fn archive_channel(&mut self, channel_id: &str, cx: &mut Cx) -> Task<Result<()>> {
        let ch = channel_id.to_string();
        let ch2 = ch.clone();
        self.request(cx, move |c| c.archive_channel(&ch2), move |s, (), cx| {
            if s.state.is_archived(&ch) {
                return; // the `channel_deleted` event came first
            }
            let follow = s.ws_follow_up(&WsEvent::ChannelDeleted { channel_id: ch.clone(), delete_at: 0 });
            let changes = s.state.apply_ws(WsEvent::ChannelDeleted { channel_id: ch.clone(), delete_at: 0 }, now_ms());
            s.apply(changes, cx);
            if let Some(f) = follow {
                s.run_ws_follow_up(f, cx);
            }
        })
    }

    /// Adds existing users to a team and emails invitations to addresses. Resolves to the number
    /// of people added or invited. Stops at the first failure (earlier ones stay done).
    pub fn invite_to_team(&mut self, team_id: &str, user_ids: Vec<Id>, emails: Vec<String>, cx: &mut Cx) -> Task<Result<usize>> {
        let team = team_id.to_string();
        self.request(
            cx,
            move |c| {
                for u in &user_ids {
                    c.add_team_member(&team, u)?;
                }
                if !emails.is_empty() {
                    c.invite_by_email(&team, &emails)?;
                }
                Ok(user_ids.len() + emails.len())
            },
            |_, n, _| n,
        )
    }

    /// Partial update of my profile (`PUT /users/me/patch`), e.g.
    /// `json!({"first_name": .., "last_name": .., "nickname": .., "position": ..})`. The answer
    /// replaces my user in `state` (`Users([me])`).
    pub fn set_profile(&mut self, patch: serde_json::Value, cx: &mut Cx) -> Task<Result<()>> {
        self.request(cx, move |c| c.patch_me(&patch), |s, user, cx| {
            let changes = s.state.add_users(vec![user]);
            s.apply(changes, cx);
        })
    }

    /// Uploads a new profile picture (PNG, JPEG, GIF or BMP; the server crops and scales it).
    /// Avatars reload everywhere once the new `last_picture_update` is known (from my refreshed
    /// profile here, and from `user_updated` on other clients).
    pub fn set_profile_image(&mut self, path: PathBuf, cx: &mut Cx) -> Task<Result<()>> {
        let me = self.state.me.clone();
        self.request(
            cx,
            move |c| {
                let io = |e: std::io::Error| mm_api::ApiError::Io(e.to_string());
                let len = std::fs::metadata(&path).map_err(io)?.len();
                if len > 50 * 1024 * 1024 {
                    return Err(mm_api::ApiError::Io("That image is too large (50 MB at most).".into()));
                }
                let bytes = std::fs::read(&path).map_err(io)?;
                let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "image.png".into());
                c.set_profile_image(&me, &name, media::mime_for(&name), &bytes)?;
                c.me()
            },
            |s, user, cx| {
                let changes = s.state.add_users(vec![user]);
                s.apply(changes, cx);
            },
        )
    }
}
