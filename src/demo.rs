//! `--demo`: made-up servers and messages, with no network and no account, to check the
//! interface without logging in.

use crate::discord::model::*;
use crate::state::{Guild, ReadMark, Store, View, build_tree};

const EPOCH_MS: u64 = 1_420_070_400_000;

fn id_minutes_ago(minutes: u64, salt: u64) -> Id {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    Id(((now - minutes * 60_000 - EPOCH_MS) << 22) | salt)
}

fn user(id: u64, name: &str, avatar_slot: u64) -> User {
    // Ids chosen so `(id >> 22) % 6` picks the default avatar color.
    User { id: Id((id << 22) | avatar_slot), username: name.to_lowercase(), global_name: Some(name.to_owned()), ..Default::default() }
}

fn text_channel(id: u64, name: &str, parent: Option<u64>, position: i32, kind: u8) -> Channel {
    Channel {
        id: Id(id),
        kind,
        name: Some(name.to_owned()),
        parent_id: parent.map(Id),
        position,
        topic: (name == "general").then(|| "Talk about anything. Be nice.".to_owned()),
        ..Default::default()
    }
}

fn message(id: Id, channel: u64, author: &User, content: &str) -> Message {
    Message {
        id,
        channel_id: Id(channel),
        guild_id: Some(Id(10)),
        author: author.clone(),
        content: content.to_owned(),
        ..Default::default()
    }
}

/// The demo account's own call: in the Lounge, with Ana talking.
pub fn call() -> crate::app::Call {
    crate::app::Call {
        guild: Some(Id(10)),
        channel: Id(111),
        state: crate::voice::CallState::Connected,
        speaking: [user(7, "Ana", 1).id].into_iter().collect(),
        chimed: true,
    }
}

/// A made-up profile for the demo's profile screens.
pub fn profile(store: &Store, user: Id) -> UserProfile {
    let mutual_friends = store.people.values().filter(|u| u.id != user && !u.bot).take(2).cloned().collect();
    UserProfile {
        user: ProfileDetails {
            accent_color: Some(0x3ba55c),
            bio: Some("Rust, synths and too many tabs open.\nBuilding small tools that start fast.".into()),
            ..Default::default()
        },
        user_profile: Some(ProfileDetails { pronouns: Some("she/her".into()), ..Default::default() }),
        mutual_guilds: vec![MutualGuild { id: Id(10), nick: None }, MutualGuild { id: Id(20), nick: Some("ana.design".into()) }],
        mutual_friends,
        connected_accounts: vec![ConnectedAccount { kind: "github".into(), name: "ana-codes".into(), verified: true }],
        ..Default::default()
    }
}

/// A made-up invite for `--demo-join`.
pub fn invite(store: &Store) -> Invite {
    Invite {
        code: "night-shift".into(),
        guild: Some(InviteGuild { id: Id(99), name: "Night Shift Devs".into(), icon: None, description: Some("Late-night pair programming and code reviews.".into()) }),
        channel: Some(InviteChannel { id: Id(991), kind: channel_kind::TEXT }),
        inviter: store.people.values().find(|u| u.username == "leo").cloned(),
        approximate_member_count: Some(5_678),
        approximate_presence_count: Some(1_234),
    }
}

/// The accounts kept on the demo's PC: Ferris and a second one.
pub fn accounts(store: &Store) -> Vec<crate::accounts::Account> {
    let mut list: Vec<crate::accounts::Account> = store.me.iter().map(crate::accounts::Account::from_user).collect();
    list.push(crate::accounts::Account::from_user(&user(15, "Ferris Alt", 5)));
    list
}

pub fn fill(store: &mut Store) -> View {
    let me = user(6, "Ferris", 0);
    let ana = user(7, "Ana", 1);
    let leo = user(8, "Leo", 2);
    let bot = User { bot: true, ..user(9, "Release Bot", 3) };

    let everyone = Role { id: Id(10), name: "@everyone".into(), permissions: 1 << 10, ..Default::default() };
    let mods = Role { id: Id(11), name: "mods".into(), color: 0x3ba55c, position: 2, ..Default::default() };
    let mut general_guild = Guild {
        id: Id(10),
        name: "Rust Club".into(),
        roles: vec![everyone, mods],
        my_roles: Some(vec![]),
        channels: vec![
            text_channel(100, "Text channels", None, 0, channel_kind::CATEGORY),
            text_channel(101, "general", Some(100), 0, channel_kind::TEXT),
            text_channel(102, "announcements", Some(100), 1, channel_kind::ANNOUNCEMENT),
            text_channel(103, "help", Some(100), 2, channel_kind::TEXT),
            text_channel(104, "showcase", Some(100), 3, channel_kind::TEXT),
            text_channel(110, "Voice", None, 1, channel_kind::CATEGORY),
            text_channel(111, "Lounge", Some(110), 0, channel_kind::VOICE),
        ],
        ..Default::default()
    };
    general_guild.channels.iter_mut().for_each(|c| c.guild_id = Some(Id(10)));
    general_guild.channels[3].last_message_id = Some(id_minutes_ago(3, 1));
    general_guild.channels[4].last_message_id = Some(id_minutes_ago(2, 1));

    let other = |id: u64, name: &str| Guild {
        id: Id(id),
        name: name.into(),
        roles: vec![Role { id: Id(id), permissions: 1 << 10, ..Default::default() }],
        my_roles: Some(vec![]),
        channels: vec![Channel { id: Id(id + 1), guild_id: Some(Id(id)), name: Some("general".into()), ..Default::default() }],
        ..Default::default()
    };
    store.guilds = vec![general_guild, other(20, "Design Lab"), other(30, "Night Owls Gaming"), other(40, "Open Source Café")];
    for guild in &mut store.guilds {
        guild.tree = build_tree(guild, me.id);
    }

    store.reads.insert(Id(103), ReadMark { last_read: Some(id_minutes_ago(60, 0)), mentions: 0 });
    store.reads.insert(Id(104), ReadMark { last_read: Some(id_minutes_ago(60, 0)), mentions: 2 });

    store.dms = vec![
        Channel { id: Id(500), kind: channel_kind::DM, recipients: vec![ana.clone()], ..Default::default() },
        Channel { id: Id(501), kind: channel_kind::DM, recipients: vec![leo.clone()], ..Default::default() },
        Channel {
            id: Id(502),
            kind: channel_kind::GROUP_DM,
            name: Some("Weekend crew".into()),
            recipients: vec![ana.clone(), leo.clone()],
            owner_id: Some(me.id),
            ..Default::default()
        },
    ];

    let mut reply = message(id_minutes_ago(30, 2), 101, &leo, "Is the new build out yet? 👀");
    reply.reactions = vec![Reaction { emoji: Emoji { name: Some("👍".into()), ..Default::default() }, count: 3, me: true }];
    let mut answer =
        message(id_minutes_ago(29, 3), 101, &ana, &format!("Yes! <@{}> shipped it this morning. Notes: https://example.com/notes", me.id));
    answer.referenced_message = Some(Box::new(reply.clone()));
    answer.mentions = vec![me.clone()];
    let mut release = message(id_minutes_ago(20, 4), 101, &bot, "");
    release.embeds = vec![Embed {
        title: Some("Chigocord 0.1.0".into()),
        url: Some("https://example.com/release".into()),
        description: Some("**Faster startup**: the window opens with cached content while the gateway connects.\n- QR login\n- zlib-stream gateway".into()),
        color: Some(0x7385d8),
        fields: vec![EmbedField { name: "Binary".into(), value: "`chigocord.exe`".into() }],
        footer: Some(EmbedText { name: "Released just now".into() }),
        ..Default::default()
    }];
    let mut gif = message(id_minutes_ago(3, 9), 101, &ana, "");
    gif.embeds = vec![Embed {
        kind: Some("gifv".into()),
        url: Some("https://tenor.com/view/discord-uwu-oo-o-gif-19163518".into()),
        thumbnail: Some(EmbedMedia {
            url: "https://media.tenor.com/gu_pecZ_PLoAAAAd/discord-uwu.gif".into(),
            width: Some(220),
            height: Some(222),
            ..Default::default()
        }),
        video: Some(EmbedMedia { url: "https://media.tenor.com/gu_pecZ_PLoAAAPo/discord-uwu.mp4".into(), ..Default::default() }),
        ..Default::default()
    }];
    let mut notes = message(id_minutes_ago(9, 11), 101, &leo, "Startup numbers from last night's run:");
    notes.attachments = vec![Attachment {
        id: Id(9001),
        filename: "startup-benchmarks.pdf".into(),
        url: "https://cdn.discordapp.com/attachments/101/9001/startup-benchmarks.pdf".into(),
        content_type: Some("application/pdf".into()),
        size: 2_516_582,
        ..Default::default()
    }];
    let messages = vec![
        reply,
        answer,
        message(id_minutes_ago(29, 5), 101, &ana, "It opens before you can blink. ~~Electron~~ *native*, written in __Rust__."),
        release,
        message(id_minutes_ago(12, 6), 101, &me, "Here is the hot path:\n```rust\nfn main() {\n    println!(\"hello from chigocord\");\n}\n```"),
        message(id_minutes_ago(11, 7), 101, &me, "> zero JavaScript\nand `0` Chromium processes"),
        notes,
        message(
            id_minutes_ago(8, 12),
            101,
            &ana,
            "Release checklist:\n- CI green\n- signed zip\n  - sha256 next to it\n1. tag it\n2. publish\n-# goes out with the automatic update\nThe ||startup time|| is in [the changelog](https://github.com/Emanuel250YT/chigocord/blob/main/CHANGELOG.md).",
        ),
        Message {
            reactions: vec![
                Reaction { emoji: Emoji { id: None, name: Some("🚀".into()), animated: false }, count: 3, me: true },
                Reaction { emoji: Emoji { id: None, name: Some("👍".into()), animated: false }, count: 1, me: false },
            ],
            ..message(id_minutes_ago(5, 8), 101, &leo, "Ping the <@&11> when it lands in <#102> 🚀")
        },
        gif,
    ];
    let log = store.log(Id(101));
    log.messages = messages.into_iter().map(|m| (m.id, m)).collect();
    log.reached_start = true;
    log.fresh = true;

    store.typing.insert(Id(101), vec![(ana.id, "Ana".into(), std::time::Instant::now() + std::time::Duration::from_secs(3600))]);

    // Voice: three people in the Lounge (one streaming), and Leo calling.
    let mia = user(12, "Mia", 4);
    let in_lounge = |user: &User, self_mute: bool, self_stream: bool| VoiceState {
        guild_id: Some(Id(10)),
        channel_id: Some(Id(111)),
        user_id: user.id,
        self_mute,
        self_stream,
        ..Default::default()
    };
    for state in [in_lounge(&me, false, false), in_lounge(&ana, false, false), in_lounge(&mia, true, true)] {
        store.voice_state_update(state);
    }
    for person in [&ana, &leo, &mia] {
        store.people.insert(person.id, person.clone());
    }
    let leo_in_call = VoiceState { channel_id: Some(Id(501)), user_id: leo.id, ..Default::default() };
    store.call_upsert(Call { channel_id: Id(501), ringing: vec![me.id], voice_states: vec![leo_in_call] });

    // Who is online, and the member list of #general: a hoisted role, Online and Offline.
    let rin = user(13, "Rin", 5);
    let kai = user(14, "Kai", 0);
    let presence = |user: &User, status: &str, activity: Option<(u8, &str)>| Presence {
        user_id: Some(user.id),
        status: status.into(),
        activities: activity
            .map(|(kind, text)| Activity { kind, name: text.into(), state: (kind == 4).then(|| text.into()), ..Default::default() })
            .into_iter()
            .collect(),
        ..Default::default()
    };
    let presences = [
        presence(&me, "online", None),
        presence(&ana, "online", Some((0, "Factorio"))),
        presence(&leo, "idle", None),
        presence(&mia, "dnd", Some((4, "in a meeting until 6"))),
        presence(&bot, "online", Some((3, "the release queue"))),
    ];
    for presence in &presences {
        store.presence_update(presence);
    }
    // Ana's game says more than its name.
    if let Some(game) = store.presences.get_mut(&ana.id).and_then(|p| p.activities.first_mut()) {
        game.details = Some("Launching rockets".into());
        game.state = Some("In a group (2 of 4)".into());
        game.timestamps = Some(Timestamps { start: Some(chrono::Utc::now().timestamp_millis() - 4_357_000), end: None });
    }
    store.own.status = "online".into();
    store.share_activity = true;
    store.own.custom = Some(CustomStatus { text: Some("shipping v1.0".into()), emoji_name: Some("🚀".into()), ..Default::default() });
    let member = |user: &User, roles: Vec<Id>| {
        ListItem::Member(Box::new(ListMember { user: Some(user.clone()), roles, nick: None, presence: None }))
    };
    let group = |id: &str, count: u32| ListItem::Group(ListGroup { id: id.into(), count });
    store.member_list_update(MemberListUpdate {
        guild_id: Id(10),
        id: "everyone".into(),
        member_count: 7,
        online_count: 5,
        groups: vec![ListGroup { id: "11".into(), count: 1 }, ListGroup { id: "online".into(), count: 4 }, ListGroup { id: "offline".into(), count: 2 }],
        ops: vec![ListOp::Sync {
            range: [0, 99],
            items: vec![
                group("11", 1),
                member(&ana, vec![Id(11)]),
                group("online", 4),
                member(&me, vec![]),
                member(&leo, vec![]),
                member(&mia, vec![]),
                member(&bot, vec![]),
                group("offline", 2),
                member(&kai, vec![]),
                member(&rin, vec![]),
            ],
        }],
    });

    // Friends, a request to answer and one sent.
    let relationship = |user: &User, kind: u8| Relationship { id: user.id, kind, user: Some(user.clone()), nickname: None };
    for (user, kind) in [
        (&ana, relationship_kind::FRIEND),
        (&leo, relationship_kind::FRIEND),
        (&mia, relationship_kind::FRIEND),
        (&kai, relationship_kind::INCOMING),
        (&rin, relationship_kind::OUTGOING),
    ] {
        store.relationship_upsert(relationship(user, kind));
    }

    store.me = Some(me);
    store.reindex();
    View::Guild { guild: Id(10), channel: Some(Id(101)) }
}

/// `--demo-group-call`: this account and Ana in the Weekend crew group's call; Leo can be rung.
pub fn group_call(app: &mut crate::app::App) {
    let group = Id(502);
    let Some(me) = app.store.me.clone() else { return };
    let Some(ana) = app.store.people.values().find(|u| u.username == "ana").cloned() else { return };
    let states: Vec<VoiceState> =
        [&me, &ana].iter().map(|u| VoiceState { channel_id: Some(group), user_id: u.id, ..Default::default() }).collect();
    for state in &states {
        app.store.voice_state_update(state.clone());
    }
    app.store.call_upsert(Call { channel_id: group, ringing: Vec::new(), voice_states: states });
    let speaking = std::iter::once(ana.id).collect();
    app.call = Some(crate::app::Call { guild: None, channel: group, state: crate::voice::CallState::Connected, speaking, chimed: true });
    app.open_dm(group);
}

/// The soundboard of the demo: a few sounds of its own (no files: the demo plays nothing) and
/// two of the Rust Club server's.
pub fn sounds() -> std::collections::BTreeMap<Option<Id>, Vec<crate::soundboard::Sound>> {
    let sound = |id: u64, name: &str, emoji: &str, guild: Option<Id>| crate::soundboard::Sound {
        sound_id: Id(id),
        name: name.into(),
        volume: 1.0,
        emoji_name: Some(emoji.into()),
        guild_id: guild,
        available: true,
        ..Default::default()
    };
    let defaults = [("Applause", "👏"), ("Drum roll", "🥁"), ("Duck", "🦆"), ("Crickets", "🦗"), ("Air horn", "📯"), ("Sad trombone", "🎺")]
        .iter()
        .enumerate()
        .map(|(i, (name, emoji))| sound(900 + i as u64, name, emoji, None))
        .collect();
    let club = vec![sound(950, "GG", "🏆", Some(Id(10))), sound(951, "Ship it", "🚀", Some(Id(10))), sound(952, "Compiling…", "⏳", Some(Id(10)))];
    [(None, defaults), (Some(Id(10)), club)].into_iter().collect()
}

/// `--demo-voice-reactions`: reactions on their way up in the voice channel.
pub fn voice_reactions(app: &mut crate::app::App) {
    let later = |ms: u64| std::time::Instant::now() + std::time::Duration::from_millis(ms);
    let ana = app.store.people.values().find(|u| u.username == "ana").map(|u| u.id);
    let me = app.store.me_id();
    let emoji = |name: &str| Emoji { name: Some(name.into()), ..Default::default() };
    // The screenshot is taken 4 s in: these are then half a second to a second on their way.
    for (user, name, at) in [(ana, "🔥", 3_000), (ana, "😂", 3_500), (me, "🎉", 3_200)] {
        if let Some(user) = user {
            app.voice_effects.push(crate::app::VoiceFx { user, emoji: emoji(name), at: later(at) });
        }
    }
}

/// What the demo's account is doing: a game found by its program, and one that says more.
pub fn doing() -> Vec<crate::activity::Doing> {
    let since = chrono::Utc::now().timestamp_millis() - 2_715_000;
    let doing = |id: u64, json: serde_json::Value| crate::activity::Doing { id: Id(id), name: json["name"].as_str().unwrap_or_default().into(), also: Vec::new(), unsure: false, icon: None, json };
    vec![
        doing(960, serde_json::json!({ "name": "Code Editor", "type": 0, "application_id": "960", "details": "Editing main.rs", "state": "chigocord", "timestamps": { "start": since } })),
        doing(961, serde_json::json!({ "name": "Factorio", "type": 0, "application_id": "961", "timestamps": { "start": since } })),
    ]
}

/// `--demo-cameras`: Ana's and Mia's cameras on in the call, over pictures made here.
pub fn cameras(app: &mut crate::app::App) {
    let shared = std::sync::Arc::new(crate::stream::cameras::Cameras::default());
    for (slot, name) in ["ana", "mia"].into_iter().enumerate() {
        let Some(user) = app.store.people.values().find(|u| u.username == name).map(|u| u.id) else { continue };
        let state = app.store.voice_in(app.call.as_ref().map_or(Id(111), |call| call.channel)).into_iter().find(|state| state.user_id == user).cloned();
        let Some(state) = state else { continue };
        app.store.voice_state_update(VoiceState { self_video: true, ..state });
        camera_picture(&shared.of(user), slot);
    }
    app.cameras = Some(crate::app::CallCameras::new(shared));
}

/// Someone at their desk, as plain shapes: a lit wall, a head and shoulders.
fn camera_picture(preview: &crate::stream::Preview, slot: usize) {
    let (width, height) = (640u32, 360u32);
    let (wall, skin, shirt) = [([92, 84, 120], [224, 178, 148], [58, 122, 140]), ([70, 104, 96], [156, 108, 82], [196, 120, 72])][slot % 2];
    let center = if slot.is_multiple_of(2) { 300.0 } else { 350.0 };
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let (dx, dy) = (x as f32 - center, y as f32);
            let inside = |cy: f32, rx: f32, ry: f32| (dx / rx).powi(2) + ((dy - cy) / ry).powi(2) < 1.0;
            let light = 1.15 - (dx.abs() / 640.0) - dy / 1200.0;
            let color: [u8; 3] = if inside(150.0, 58.0, 74.0) { skin } else if inside(390.0, 170.0, 150.0) { shirt } else { wall };
            rgba.extend(color.map(|channel| (f32::from(channel) * light).clamp(0.0, 255.0) as u8));
            rgba.push(255);
        }
    }
    preview.put(width, height, rgba);
}

/// A made-up picture for a watched stream: a code editor-like layout in the demo's colors, so
/// the screenshot shows how sharp a watched stream looks (no stream is received in the demo).
pub fn watched_picture(preview: &crate::stream::Preview) {
    let (width, height) = (1280u32, 720u32);
    let mut rgba = vec![0u8; (width * height * 4) as usize];
    for y in 0..height {
        for x in 0..width {
            let at = ((y * width + x) * 4) as usize;
            let (mut r, mut g, mut b) = (30u8, 31u8, 36u8);
            if x < 220 {
                (r, g, b) = (24, 25, 29);
            }
            // Lines of "code": short bars in a few colors on alternate rows.
            let row = y / 18;
            let column = x.saturating_sub(250) / 9;
            if x >= 250 && y % 18 < 10 && y > 40 {
                let length = 20 + (row * 37 % 60);
                let indent = (row % 4) * 4;
                if column >= indent && column < indent + length {
                    (r, g, b) = match (row + column / 9) % 4 {
                        0 => (198, 120, 221),
                        1 => (97, 175, 239),
                        2 => (152, 195, 121),
                        _ => (220, 223, 228),
                    };
                }
            }
            if y < 32 {
                (r, g, b) = (43, 45, 49);
            }
            rgba[at..at + 4].copy_from_slice(&[r, g, b, 255]);
        }
    }
    preview.put(width, height, rgba);
}

/// The demo's chat in #general.
const GENERAL: Id = Id(101);

/// `--demo-reply`: answering Leo's last message with a draft typed, his ping on; above it Mia
/// answered a message that was deleted since.
pub fn reply(app: &mut crate::app::App) {
    if let Some(mia) = app.store.people.values().find(|u| u.username == "mia").cloned() {
        let mut answer = message(id_minutes_ago(4, 13), GENERAL.0, &mia, "wait, where did the link go?");
        answer.kind = message_kind::REPLY;
        answer.message_reference = Some(MessageReference { message_id: Some(id_minutes_ago(6, 14)), channel_id: Some(GENERAL), guild_id: Some(Id(10)) });
        app.store.log(GENERAL).messages.insert(answer.id, answer);
    }
    let leo = app.store.log(GENERAL).messages.values().rev().find(|m| m.author.username == "leo").map(|m| m.id);
    if let Some(leo) = leo {
        crate::ui::compose::start_reply(app, GENERAL, leo);
        app.drafts.insert(GENERAL, "On it, I'll ping them as soon as the tag is out.".into());
    }
}

/// `--demo-edit`: the account's last message being edited, with an earlier edit marked
/// "(edited)".
pub fn edit(app: &mut crate::app::App) {
    let me = app.store.me_id();
    let earlier = app.store.log(GENERAL).messages.values_mut().find(|m| Some(m.author.id) == me && m.content.contains("```"));
    if let Some(earlier) = earlier {
        earlier.edited_timestamp = Some(chrono::Utc::now().to_rfc3339());
    }
    if app.edit_last(GENERAL)
        && let Some(editing) = app.editing.as_mut()
    {
        editing.draft = "> zero JavaScript\nand `0` Chromium processes, even in a call".into();
    }
}

/// `--demo-delete`: the question before deleting the account's last message.
pub fn delete(app: &mut crate::app::App) {
    if let Some(message) = app.store.last_editable(GENERAL) {
        app.delete_ask = Some(crate::ui::compose::DeleteAsk::new(message));
    }
}

/// A pointer the demo pretends for screenshots of a message's menu and actions: over the
/// account's last message, with Shift held, or right-clicking it once.
#[derive(Clone, Copy, Debug)]
pub struct Pointer {
    shift: bool,
    right_click: bool,
    clicked: bool,
}

fn target_id() -> egui::Id {
    egui::Id::unique("demo-pointer-target")
}

fn target_rect_id() -> egui::Id {
    egui::Id::unique("demo-pointer-rect")
}

/// `--demo-message-actions` (`shift`) and `--demo-message-menu` (`right_click`): the account
/// just wrote, and its message is the one pointed at.
pub fn point_at_own_message(app: &mut crate::app::App, ctx: &egui::Context, shift: bool, right_click: bool) {
    if let Some(me) = app.store.me.clone() {
        let note = message(id_minutes_ago(1, 15), GENERAL.0, &me, "Tag pushed, the release notes are next.");
        app.store.log(GENERAL).messages.insert(note.id, note);
    }
    let Some(target) = app.store.last_editable(GENERAL).map(|m| m.id) else { return };
    ctx.data_mut(|data| data.insert_temp(target_id(), target));
    app.demo_pointer = Some(Pointer { shift, right_click, clicked: false });
}

/// The message the demo points at, if any (looked up once a frame by the chat).
pub fn pointer_target(ctx: &egui::Context) -> Option<Id> {
    ctx.data(|data| data.get_temp::<Id>(target_id()))
}

/// Where the chat drew it.
pub fn place_target(ctx: &egui::Context, rect: egui::Rect) {
    ctx.data_mut(|data| data.insert_temp(target_rect_id(), rect));
}

/// Adds the pretended pointer to the window's input: over the message's text, and the
/// right-click once the chat has settled.
pub fn pointer_input(pointer: &mut Pointer, started: std::time::Instant, ctx: &egui::Context, input: &mut egui::RawInput) {
    let Some(rect) = ctx.data(|data| data.get_temp::<egui::Rect>(target_rect_id())) else { return };
    let at = egui::pos2(rect.left() + 300.0, rect.center().y + 4.0);
    let modifiers = egui::Modifiers { shift: pointer.shift, ..Default::default() };
    input.events.push(egui::Event::ModifiersChanged(modifiers));
    input.events.push(egui::Event::PointerMoved(at));
    if pointer.right_click && !pointer.clicked && started.elapsed() > std::time::Duration::from_millis(2500) {
        pointer.clicked = true;
        for pressed in [true, false] {
            input.events.push(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed, modifiers });
        }
    }
}

/// `--demo-watch`: watching Mia's stream in the Lounge.
pub fn watch(app: &mut crate::app::App) {
    if let Some(mia) = app.store.people.values().find(|u| u.username == "mia").map(|u| u.id) {
        app.watch(mia);
    }
}
