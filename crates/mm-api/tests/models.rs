//! Deserialization of realistic (anonymized) Mattermost payloads.
use mm_api::models::*;

#[test]
fn user_with_null_and_non_string_maps() {
    let json = r#"{
        "id":"u1aaaaaaaaaaaaaaaaaaaaaaaa","create_at":1700000000000,"update_at":1700000001000,"delete_at":0,
        "username":"bruno","auth_data":"","auth_service":"","email":"bruno@example.com","nickname":"J",
        "first_name":"Bruno","last_name":"Tester","position":"Dev","roles":"system_user system_admin",
        "props":{"customStatus":"{\"emoji\":\"palm_tree\",\"text\":\"Away\",\"duration\":\"date_and_time\",\"expires_at\":\"2030-01-02T03:04:05Z\"}","last_search_pointer":"3"},
        "notify_props":{"channel":"true","desktop":"mention","first_name":"false","mention_keys":"bruno,@bruno","push":"mention"},
        "last_picture_update":1700000002000,"locale":"en",
        "timezone":{"automaticTimezone":"Europe/Amsterdam","manualTimezone":"","useAutomaticTimezone":true},
        "is_bot":false,"mfa_active":false,"unknown_future_field":{"a":1}
    }"#;
    let u: User = serde_json::from_str(json).unwrap();
    assert_eq!(u.username, "bruno");
    assert_eq!(u.full_name(), "Bruno Tester");
    assert!(u.is_system_admin());
    assert_eq!(u.timezone.get("useAutomaticTimezone").map(String::as_str), Some("true"));
    assert_eq!(u.timezone_name(), Some("Europe/Amsterdam"));
    let cs = u.custom_status_raw().unwrap();
    assert_eq!((cs.emoji.as_str(), cs.text.as_str()), ("palm_tree", "Away"));

    let minimal: User = serde_json::from_str(r#"{"id":"x","props":null,"notify_props":null,"timezone":null}"#).unwrap();
    assert!(minimal.props.is_empty() && minimal.custom_status_raw().is_none());
}

#[test]
fn post_list_with_metadata() {
    let json = r#"{
      "order":["p2","p1"],
      "posts":{
        "p1":{"id":"p1","create_at":1000,"update_at":1000,"edit_at":0,"delete_at":0,"is_pinned":false,"user_id":"u1",
              "channel_id":"c1","root_id":"","original_id":"","message":"hello","type":"","props":{},"hashtags":"",
              "file_ids":null,"pending_post_id":"","reply_count":2,"last_reply_at":0,"participants":null,
              "metadata":{"embeds":[{"type":"opengraph","url":"https://example.com","data":{"title":"T"}}],
                          "images":{"https://example.com/a.png":{"width":640,"height":480,"format":"png","frame_count":0}},
                          "reactions":[{"user_id":"u2","post_id":"p1","emoji_name":"tada","create_at":1500}]}},
        "p2":{"id":"p2","create_at":2000,"update_at":2500,"edit_at":2500,"delete_at":0,"is_pinned":true,"user_id":"u2",
              "channel_id":"c1","root_id":"p1","message":"reply","type":"","props":{"swiftymost_encrypted":"{\"v\":1}","from_bot":"true"},
              "file_ids":["f1"],"reply_count":2,"is_following":true,
              "participants":[{"id":"u1"},{"id":"u2","username":"dylan"}],
              "metadata":{"files":[{"id":"f1","user_id":"u2","post_id":"p2","channel_id":"c1","create_at":2000,"name":"shot.png",
                          "extension":"png","size":12345,"mime_type":"image/png","width":800,"height":600,"has_preview_image":true,
                          "mini_preview":"/9j/4AAQ"}],
                          "priority":{"priority":"urgent","requested_ack":true},
                          "acknowledgements":[{"user_id":"u1","post_id":"p2","acknowledged_at":2600}]}}
      },
      "next_post_id":"","prev_post_id":"p0","has_next":false
    }"#;
    let list: PostList = serde_json::from_str(json).unwrap();
    let ordered: Vec<&str> = list.ordered().map(|p| p.id.as_str()).collect();
    assert_eq!(ordered, ["p2", "p1"]);
    let p1 = &list.posts["p1"];
    assert!(p1.file_ids.is_empty() && p1.participants.is_empty());
    assert_eq!(p1.metadata.embeds[0].kind, "opengraph");
    assert_eq!(p1.metadata.images["https://example.com/a.png"].width, 640);
    assert_eq!(p1.metadata.reactions[0].emoji_name, "tada");
    assert_eq!(p1.thread_id(), "p1");
    let p2 = &list.posts["p2"];
    assert!(p2.is_encrypted() && p2.from_bot() && p2.is_reply() && p2.is_pinned);
    assert_eq!(p2.thread_id(), "p1");
    assert_eq!(p2.is_following, Some(true));
    assert_eq!(p2.participants.len(), 2);
    assert!(p2.metadata.files[0].is_image());
    assert_eq!(p2.metadata.priority.as_ref().unwrap().priority, "urgent");
    // Round trip keeps the important parts.
    let again: Post = serde_json::from_str(&serde_json::to_string(p2).unwrap()).unwrap();
    assert_eq!(&again, p2);
    // Null metadata / props.
    let bare: Post = serde_json::from_str(r#"{"id":"p3","props":null,"metadata":null,"type":"system_join_channel"}"#).unwrap();
    assert!(bare.is_system() && bare.props.is_empty());
}

#[test]
fn channels_members_categories() {
    let ch: Vec<Channel> = serde_json::from_str(
        r#"[{"id":"c1","team_id":"t1","type":"O","display_name":"Dev","name":"dev","header":"h","purpose":"p","last_post_at":5,
             "total_msg_count":10,"total_msg_count_root":7,"creator_id":"u1","delete_at":0,"last_root_post_at":4},
            {"id":"c2","team_id":"","type":"D","name":"u1__u2","display_name":""},
            {"id":"c3","type":"G","name":"abc","display_name":"a, b, c"},
            {"id":"c4","type":"P"},{"id":"c5","type":"X"}]"#,
    )
    .unwrap();
    assert_eq!(ch.iter().map(|c| c.kind).collect::<Vec<_>>(), [ChannelType::Open, ChannelType::Direct, ChannelType::Group, ChannelType::Private, ChannelType::Open]);
    assert_eq!(serde_json::to_value(&ch[1]).unwrap()["type"], "D");
    let m: ChannelMember = serde_json::from_str(
        r#"{"channel_id":"c1","user_id":"u1","roles":"channel_user","last_viewed_at":3,"msg_count":8,"mention_count":1,
            "mention_count_root":1,"urgent_mention_count":0,"msg_count_root":6,
            "notify_props":{"desktop":"default","mark_unread":"mention","push":"default"},"last_update_at":3,
            "scheme_guest":false,"scheme_user":true,"scheme_admin":false,"explicit_roles":""}"#,
    )
    .unwrap();
    assert_eq!(m.notify_props["mark_unread"], "mention");
    let cats: SidebarCategories = serde_json::from_str(
        r#"{"order":["a","b"],"categories":[
            {"id":"a","user_id":"u1","team_id":"t1","sort_order":0,"sorting":"","type":"favorites","display_name":"Favorites","muted":false,"collapsed":false,"channel_ids":null},
            {"id":"b","user_id":"u1","team_id":"t1","sort_order":10,"sorting":"recent","type":"direct_messages","display_name":"Direct Messages","muted":false,"collapsed":true,"channel_ids":["c2","c3"]}]}"#,
    )
    .unwrap();
    assert_eq!(cats.categories[1].kind, "direct_messages");
    assert!(cats.categories[0].channel_ids.is_empty());
}

#[test]
fn client_config_getters() {
    let cfg: ClientConfig = serde_json::from_str(
        r#"{"SiteName":"Chat","Version":"12.1.0","CollapsedThreads":"default_off","EnableCustomEmoji":"true",
            "TeammateNameDisplay":"nickname_full_name","EnableSignInWithEmail":"true","EnableSignInWithUsername":"true",
            "EnableSignUpWithGitLab":"false","EnableMultifactorAuthentication":"false","MaxFileSize":"52428800",
            "MaxPostSize":"16383","PostEditTimeLimit":"-1","AllowSyncedDrafts":"true"}"#,
    )
    .unwrap();
    assert_eq!(cfg.site_name(), "Chat");
    assert_eq!(cfg.version_tuple(), (12, 1));
    assert_eq!(cfg.collapsed_threads(), "default_off");
    assert!(cfg.enable_custom_emoji() && cfg.enable_signin_with_email() && !cfg.enable_gitlab() && !cfg.enable_mfa());
    assert_eq!(cfg.max_file_size(), 52428800);
    assert_eq!(cfg.teammate_name_display(), "nickname_full_name");
    assert_eq!(cfg.post_edit_time_limit(), -1);
    assert_eq!(ClientConfig::default().collapsed_threads(), "disabled");
    assert_eq!(ClientConfig::default().max_post_size(), 16383);
}

fn event(text: &str) -> (WsEvent, i64) {
    match WsMessage::parse(text).unwrap() {
        WsMessage::Event { event, seq, .. } => (event, seq),
        other => panic!("not an event: {other:?}"),
    }
}

#[test]
fn ws_posted_has_json_in_json() {
    let (ev, seq) = event(
        r#"{"event":"posted","data":{"channel_display_name":"Dev","channel_name":"dev","channel_type":"O",
            "mentions":"[\"u1\",\"u9\"]","followers":"[\"u2\"]",
            "post":"{\"id\":\"p9\",\"create_at\":9,\"user_id\":\"u2\",\"channel_id\":\"c1\",\"root_id\":\"\",\"message\":\"hi @alex\",\"type\":\"\",\"props\":{},\"pending_post_id\":\"u2:9\",\"metadata\":{}}",
            "sender_name":"@bruno","set_online":true,"team_id":"t1"},
            "broadcast":{"omit_users":null,"user_id":"","channel_id":"c1","team_id":"","connection_id":"","omit_connection_id":""},"seq":7}"#,
    );
    assert_eq!(seq, 7);
    let WsEvent::Posted { post, channel_type, sender_name, mentions, followers, set_online, team_id, .. } = ev else {
        panic!("wrong variant")
    };
    assert_eq!(post.id, "p9");
    assert_eq!(post.pending_post_id, "u2:9");
    assert_eq!(channel_type, ChannelType::Open);
    assert_eq!(sender_name, "@bruno");
    assert_eq!(mentions, ["u1", "u9"]);
    assert_eq!(followers, ["u2"]);
    assert!(set_online);
    assert_eq!(team_id, "t1");
}

#[test]
fn ws_misc_events() {
    let (ev, _) = event(r#"{"event":"hello","data":{"connection_id":"conn1","server_version":"12.1.0.1.abc.true"},"broadcast":{"user_id":"u1"},"seq":0}"#);
    assert_eq!(ev, WsEvent::Hello { server_version: "12.1.0.1.abc.true".into(), connection_id: "conn1".into() });

    let (ev, _) = event(r#"{"event":"typing","data":{"parent_id":"","user_id":"u2"},"broadcast":{"omit_users":{"u2":true},"channel_id":"c1"},"seq":3}"#);
    assert_eq!(ev, WsEvent::Typing { channel_id: "c1".into(), parent_id: "".into(), user_id: "u2".into() });

    let (ev, _) = event(r#"{"event":"reaction_added","data":{"reaction":"{\"user_id\":\"u2\",\"post_id\":\"p1\",\"emoji_name\":\"+1\",\"create_at\":5}"},"broadcast":{"channel_id":"c1"},"seq":4}"#);
    assert!(matches!(ev, WsEvent::ReactionAdded { reaction } if reaction.emoji_name == "+1" && reaction.post_id == "p1"));

    let (ev, _) = event(r#"{"event":"status_change","data":{"status":"away","user_id":"u2"},"broadcast":{"user_id":"u2"},"seq":5}"#);
    assert_eq!(ev, WsEvent::StatusChange { user_id: "u2".into(), status: "away".into() });

    let (ev, _) = event(r#"{"event":"channel_viewed","data":{"channel_id":"c1"},"broadcast":{"user_id":"u1"},"seq":6}"#);
    assert_eq!(ev, WsEvent::ChannelViewed { channel_id: "c1".into() });

    let (ev, _) = event(r#"{"event":"multiple_channels_viewed","data":{"channel_times":{"c1":123,"c2":456}},"broadcast":{"user_id":"u1"},"seq":6}"#);
    assert!(matches!(ev, WsEvent::MultipleChannelsViewed { channel_times } if channel_times["c2"] == 456));

    let (ev, _) = event(r#"{"event":"user_updated","data":{"user":{"id":"u2","username":"bruno","last_picture_update":9}},"broadcast":{},"seq":7}"#);
    assert!(matches!(ev, WsEvent::UserUpdated { user } if user.last_picture_update == 9));

    let (ev, _) = event(r#"{"event":"preferences_changed","data":{"preferences":"[{\"user_id\":\"u1\",\"category\":\"favorite_channel\",\"name\":\"c1\",\"value\":\"true\"}]"},"broadcast":{"user_id":"u1"},"seq":8}"#);
    assert!(matches!(ev, WsEvent::PreferencesChanged { prefs } if prefs.len() == 1 && prefs[0].name == "c1"));

    let (ev, _) = event(r#"{"event":"channel_member_updated","data":{"channelMember":"{\"channel_id\":\"c1\",\"user_id\":\"u1\",\"notify_props\":{\"mark_unread\":\"mention\"}}"},"broadcast":{"user_id":"u1"},"seq":9}"#);
    assert!(matches!(ev, WsEvent::ChannelMemberUpdated { member } if member.notify_props["mark_unread"] == "mention"));

    let (ev, _) = event(r#"{"event":"sidebar_category_updated","data":{"updatedCategories":"[{\"id\":\"a\",\"type\":\"custom\",\"channel_ids\":[\"c1\"]}]"},"broadcast":{"user_id":"u1","team_id":"t1"},"seq":10}"#);
    assert!(matches!(ev, WsEvent::SidebarCategoryUpdated { team_id, categories } if team_id == "t1" && categories[0].channel_ids == ["c1"]));

    let (ev, _) = event(r#"{"event":"sidebar_category_order_updated","data":{"order":["a","b"],"team_id":"t1"},"broadcast":{"user_id":"u1"},"seq":10}"#);
    assert!(matches!(ev, WsEvent::SidebarCategoryOrderUpdated { order, .. } if order == ["a", "b"]));

    let (ev, _) = event(r#"{"event":"post_unread","data":{"channel_id":"c1","last_viewed_at":77,"mention_count":2,"mention_count_root":1,"msg_count":5,"msg_count_root":3,"team_id":"t1","urgent_mention_count":0},"broadcast":{"user_id":"u1"},"seq":11}"#);
    assert!(matches!(ev, WsEvent::PostUnread { last_viewed_at: 77, msg_count: 5, mention_count: 2, .. }));

    let (ev, _) = event(r#"{"event":"thread_read_changed","data":{"thread_id":"p1","timestamp":99,"unread_mentions":0,"unread_replies":0,"channel_id":"c1"},"broadcast":{"user_id":"u1","team_id":"t1"},"seq":12}"#);
    assert!(matches!(ev, WsEvent::ThreadReadChanged { ref thread_id, ref team_id, timestamp: 99, .. } if thread_id == "p1" && team_id == "t1"));

    let (ev, _) = event(r#"{"event":"thread_follow_changed","data":{"reply_count":3,"state":true,"thread_id":"p1"},"broadcast":{"user_id":"u1","team_id":"t1"},"seq":13}"#);
    assert_eq!(ev, WsEvent::ThreadFollowChanged { thread_id: "p1".into(), team_id: "t1".into(), following: true, reply_count: 3 });

    let (ev, _) = event(r#"{"event":"thread_updated","data":{"previous_unread_mentions":0,"previous_unread_replies":1,"thread":"{\"id\":\"p1\",\"reply_count\":3,\"unread_replies\":2,\"post\":{\"id\":\"p1\",\"channel_id\":\"c1\"},\"participants\":[{\"id\":\"u2\"}]}"},"broadcast":{"user_id":"u1","team_id":"t1"},"seq":14}"#);
    assert!(matches!(ev, WsEvent::ThreadUpdated { thread, previous_unread_replies: 1, .. } if thread.unread_replies == 2 && thread.post.channel_id == "c1"));

    let (ev, _) = event(r#"{"event":"user_removed","data":{"remover_id":"u9","user_id":"u2"},"broadcast":{"channel_id":"c1"},"seq":15}"#);
    assert_eq!(ev, WsEvent::UserRemoved { channel_id: "c1".into(), user_id: "u2".into(), remover_id: "u9".into() });
    let (ev, _) = event(r#"{"event":"user_removed","data":{"channel_id":"c1","remover_id":"u9"},"broadcast":{"user_id":"u1"},"seq":15}"#);
    assert_eq!(ev, WsEvent::UserRemoved { channel_id: "c1".into(), user_id: "u1".into(), remover_id: "u9".into() });

    let (ev, _) = event(r#"{"event":"channel_updated","data":{"channel":"{\"id\":\"c1\",\"header\":\"new\",\"type\":\"P\"}"},"broadcast":{"channel_id":"c1"},"seq":16}"#);
    assert!(matches!(ev, WsEvent::ChannelUpdated { channel } if channel.header == "new" && channel.kind == ChannelType::Private));
}

#[test]
fn ws_unknown_malformed_and_responses() {
    let (ev, _) = event(r#"{"event":"custom_com.mattermost.calls_call_start","data":{"x":1},"broadcast":{},"seq":20}"#);
    assert!(matches!(&ev, WsEvent::Unknown { event, data } if event.starts_with("custom_") && data["x"] == 1));
    assert_eq!(ev.name(), "custom_com.mattermost.calls_call_start");
    // A known event with a broken payload degrades to Unknown instead of failing.
    let (ev, _) = event(r#"{"event":"posted","data":{"post":"{not json"},"broadcast":{},"seq":21}"#);
    assert!(matches!(ev, WsEvent::Unknown { .. }));
    // Null data.
    let (ev, _) = event(r#"{"event":"license_changed","data":null,"broadcast":null,"seq":22}"#);
    assert_eq!(ev, WsEvent::LicenseChanged);

    assert_eq!(
        WsMessage::parse(r#"{"status":"OK","seq_reply":1}"#).unwrap(),
        WsMessage::Response { seq_reply: 1, ok: true, error_id: String::new(), data: serde_json::Value::Null }
    );
    let fail = WsMessage::parse(r#"{"status":"FAIL","seq_reply":1,"error":{"id":"api.web_socket_router.not_authenticated.app_error","message":"x"}}"#).unwrap();
    assert!(matches!(fail, WsMessage::Response { ok: false, error_id, .. } if error_id.contains("not_authenticated")));
    assert!(WsMessage::parse("[1,2]").is_none());
    assert!(WsMessage::parse("not json").is_none());
}
