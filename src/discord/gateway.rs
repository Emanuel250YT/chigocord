//! The real-time connection: zlib-stream compressed JSON, heartbeats, resume and reconnects.
//! Payloads are parsed here, off the UI thread, into typed events.

use std::time::{Duration, Instant};

use anyhow::{Context, anyhow};
use flate2::{Decompress, FlushDecompress};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json, value::RawValue};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Message as WsMessage, http::HeaderValue};

use crate::discord::model::*;
use crate::discord::props::{ClientProps, user_agent};

const GATEWAY: &str = "wss://gateway.discord.gg";
const QUERY: &str = "/?encoding=json&v=9&compress=zlib-stream";

#[derive(Debug)]
pub enum GatewayEvent {
    Connecting,
    Ready(Box<Ready>, Duration),
    Resumed,
    Reconnecting(String),
    /// The token was rejected: the session is over.
    LoggedOut,
    Fatal(String),
    MessageCreate(Box<Message>),
    MessageUpdate(Box<MessageUpdate>),
    MessageDelete(MessageDelete),
    ReactionAdd(ReactionEvent),
    ReactionRemove(ReactionEvent),
    Typing(TypingStart),
    MessageAck(MessageAck),
    GuildCreate(Box<RawGuild>),
    GuildUpdate(Box<GuildUpdate>),
    GuildDelete(GuildDelete),
    ChannelUpsert(Box<Channel>),
    ChannelDelete(Box<Channel>),
    RoleUpsert(RoleEvent),
    RoleDelete(RoleEvent),
    MemberUpdate(MemberUpdate),
    VoiceStateUpdate(Box<VoiceState>),
    VoiceServerUpdate(VoiceServer),
    CallUpsert(Box<Call>),
    CallDelete(CallDelete),
    VoiceEffect(Box<VoiceEffect>),
    ReadySupplemental(Box<ReadySupplemental>),
    Presence(Box<Presence>),
    MemberList(Box<MemberListUpdate>),
    Stream(Box<StreamInfo>),
    StreamServer(StreamServer),
    StreamDelete(StreamDelete),
    MembersChunk(Box<MembersChunk>),
    RelationshipAdd(Box<Relationship>),
    /// Also an update (a nickname, or a request becoming a friendship).
    RelationshipUpdate(Box<Relationship>),
    RelationshipRemove(Relationship),
    RecipientAdd(Box<RecipientEvent>),
    RecipientRemove(Box<RecipientEvent>),
    GuildSettingsUpdate(Box<GuildSettings>),
    GuildEmojis(Box<GuildEmojisUpdate>),
    GuildStickers(Box<GuildStickersUpdate>),
    UserSettings(Box<UserSettingsUpdate>),
    /// The account's clients open now, with what each says it is doing.
    Sessions(Vec<ClientSession>),
}

/// Commands from the session to the open connection.
#[derive(Debug)]
pub enum GatewayCommand {
    /// Ask for live events of a guild and the windows (`[first, last]` rows) of one channel's
    /// member list, as the web client does when a channel is opened or its list scrolled.
    Subscribe { guild: Id, channel: Id, ranges: Vec<[u32; 2]> },
    /// Join, move between or leave (`channel: None`) voice channels and calls. Direct-message calls
    /// have no guild.
    VoiceState { guild: Option<Id>, channel: Option<Id>, self_mute: bool, self_deaf: bool },
    /// Go Live in the call the account is in (`guild: None` for direct-message calls).
    StreamCreate { guild: Option<Id>, channel: Id },
    StreamSetPaused { key: String, paused: bool },
    StreamDelete { key: String },
    /// Starts watching someone's stream (op 20); `StreamDelete` stops.
    StreamWatch { key: String },
    /// The roles and nicknames of these people in a guild (op 8), for message authors; the
    /// answer is GUILD_MEMBERS_CHUNK.
    RequestMembers { guild: Id, users: Vec<Id> },
    /// The members of a guild whose name starts like this (op 8), to mention them.
    SearchMembers { guild: Id, query: String },
    /// The account's own status, custom status and what it is doing (op 3).
    Presence { status: String, custom: Option<CustomStatus>, activities: Vec<Value> },
}

#[derive(Deserialize)]
struct Frame<'a> {
    op: u8,
    #[serde(borrow)]
    d: Option<&'a RawValue>,
    s: Option<u64>,
    t: Option<&'a str>,
}

struct Inflater {
    z: Decompress,
    buffer: Vec<u8>,
}

impl Inflater {
    fn new() -> Self {
        Self { z: Decompress::new(true), buffer: Vec::new() }
    }

    /// Feeds one binary frame; returns a whole JSON payload once its zlib flush marker arrives.
    fn push(&mut self, data: &[u8]) -> anyhow::Result<Option<String>> {
        self.buffer.extend_from_slice(data);
        if !self.buffer.ends_with(&[0, 0, 0xff, 0xff]) {
            return Ok(None);
        }
        let mut out = Vec::with_capacity(self.buffer.len() * 6);
        let mut offset = 0;
        loop {
            if out.capacity() - out.len() < 32 * 1024 {
                out.reserve(out.capacity().max(64 * 1024));
            }
            let before = self.z.total_in();
            self.z.decompress_vec(&self.buffer[offset..], &mut out, FlushDecompress::Sync)?;
            offset += (self.z.total_in() - before) as usize;
            if offset >= self.buffer.len() && out.len() < out.capacity() {
                break;
            }
        }
        if self.buffer.capacity() > 256 * 1024 {
            // READY arrives as megabytes at once; do not keep that much for the small events after it.
            self.buffer = Vec::new();
        } else {
            self.buffer.clear();
        }
        out.shrink_to_fit();
        Ok(Some(String::from_utf8(out)?))
    }
}

struct Session {
    id: String,
    seq: Option<u64>,
    resume_url: String,
}

enum Exit {
    /// Try to resume the session on a new connection.
    Resume(String),
    /// Start a new session (identify again).
    Reidentify(String),
    LoggedOut,
    Fatal(String),
}

pub async fn run(
    token: String,
    props: std::sync::Arc<ClientProps>,
    events: UnboundedSender<GatewayEvent>,
    mut commands: UnboundedReceiver<GatewayCommand>,
) {
    let mut session: Option<Session> = None;
    let mut failures = 0u32;
    loop {
        let _ = events.send(GatewayEvent::Connecting);
        let started = Instant::now();
        let exit = connection(&token, &props, &events, &mut commands, &mut session, started).await;
        let reason = match exit {
            Ok(Exit::Resume(reason)) => reason,
            Ok(Exit::Reidentify(reason)) => {
                session = None;
                reason
            }
            Ok(Exit::LoggedOut) => {
                let _ = events.send(GatewayEvent::LoggedOut);
                return;
            }
            Ok(Exit::Fatal(reason)) => {
                let _ = events.send(GatewayEvent::Fatal(reason));
                return;
            }
            Err(error) => format!("{error:#}"),
        };
        failures = if started.elapsed() > Duration::from_secs(60) { 1 } else { failures + 1 };
        let wait = Duration::from_millis((500u64 << failures.min(6)).min(30_000));
        let _ = events.send(GatewayEvent::Reconnecting(reason));
        tokio::time::sleep(wait).await;
    }
}

async fn connection(
    token: &str,
    props: &ClientProps,
    events: &UnboundedSender<GatewayEvent>,
    commands: &mut UnboundedReceiver<GatewayCommand>,
    session: &mut Option<Session>,
    started: Instant,
) -> anyhow::Result<Exit> {
    let base = session.as_ref().map(|s| s.resume_url.trim_end_matches('/').to_owned()).unwrap_or_else(|| GATEWAY.to_owned());
    let mut request = format!("{base}{QUERY}").into_client_request()?;
    request.headers_mut().insert("Origin", HeaderValue::from_static("https://discord.com"));
    request.headers_mut().insert("User-Agent", HeaderValue::from_str(user_agent())?);
    let (mut ws, _) = tokio_tungstenite::connect_async(request).await.context("could not connect")?;

    let mut inflater = Inflater::new();
    // The guild whose member list and typing are subscribed to in this connection.
    let mut subscribed: Option<Id> = None;
    let mut heartbeat: Option<tokio::time::Interval> = None;
    let mut acked = true;

    loop {
        let tick = async {
            match heartbeat.as_mut() {
                Some(interval) => {
                    interval.tick().await;
                }
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            frame = ws.next() => {
                let frame = match frame {
                    Some(frame) => frame.context("connection lost")?,
                    None => return Ok(Exit::Resume("connection closed".into())),
                };
                let text = match frame {
                    WsMessage::Binary(data) => match inflater.push(&data)? {
                        Some(text) => text,
                        None => continue,
                    },
                    WsMessage::Text(text) => text.to_string(),
                    WsMessage::Close(close) => {
                        let code = close.as_ref().map(|c| u16::from(c.code)).unwrap_or(1000);
                        let reason = close.map(|c| c.reason.to_string()).unwrap_or_default();
                        return Ok(match code {
                            4004 => Exit::LoggedOut,
                            4010..=4014 => Exit::Fatal(format!("Discord closed the connection ({code}: {reason})")),
                            4007 | 4009 => Exit::Reidentify(format!("session expired ({code})")),
                            _ => Exit::Resume(format!("closed ({code} {reason})")),
                        });
                    }
                    _ => continue,
                };
                let frame: Frame = serde_json::from_str(&text).context("bad gateway frame")?;
                if let Some(seq) = frame.s
                    && let Some(session) = session.as_mut() {
                        session.seq = Some(seq);
                    }
                match frame.op {
                    // Dispatch
                    0 => {
                        let (Some(kind), Some(data)) = (frame.t, frame.d) else { continue };
                        if kind == "READY" {
                            let ready = parse_ready(data.get())?;
                            *session = Some(Session {
                                id: ready.session_id.clone(),
                                seq: frame.s,
                                resume_url: ready.resume_gateway_url.clone().unwrap_or_else(|| GATEWAY.to_owned()),
                            });
                            let _ = events.send(GatewayEvent::Ready(Box::new(ready), started.elapsed()));
                        } else if kind == "RESUMED" {
                            let _ = events.send(GatewayEvent::Resumed);
                        } else if let Some(event) = dispatch(kind, data.get()) {
                            let _ = events.send(event);
                        }
                    }
                    // Heartbeat request
                    1 => {
                        send_heartbeat(&mut ws, session).await?;
                    }
                    // Reconnect
                    7 => return Ok(Exit::Resume("Discord asked to reconnect".into())),
                    // Invalid session
                    9 => {
                        let resumable = frame.d.map(|d| d.get() == "true").unwrap_or(false);
                        tokio::time::sleep(Duration::from_millis(1000 + rand::random::<u64>() % 4000)).await;
                        return Ok(if resumable { Exit::Resume("invalid session".into()) } else { Exit::Reidentify("invalid session".into()) });
                    }
                    // Hello
                    10 => {
                        let interval_ms = frame
                            .d
                            .and_then(|d| serde_json::from_str::<Value>(d.get()).ok())
                            .and_then(|d| d.get("heartbeat_interval").and_then(Value::as_u64))
                            .unwrap_or(41_250);
                        let period = Duration::from_millis(interval_ms);
                        let jitter = Duration::from_millis(rand::random::<u64>() % interval_ms.max(1));
                        heartbeat = Some(tokio::time::interval_at(tokio::time::Instant::now() + jitter, period));
                        acked = true;
                        let hello = match session.as_ref() {
                            Some(s) => json!({ "op": 6, "d": { "token": token, "session_id": s.id, "seq": s.seq } }),
                            None => identify(token, props),
                        };
                        ws.send(WsMessage::text(hello.to_string())).await?;
                    }
                    // Heartbeat ACK
                    11 => acked = true,
                    _ => {}
                }
            }
            _ = tick => {
                if !acked {
                    return Ok(Exit::Resume("no heartbeat answer".into()));
                }
                acked = false;
                send_heartbeat(&mut ws, session).await?;
            }
            command = commands.recv() => {
                match command {
                    Some(GatewayCommand::Subscribe { guild, channel, ranges }) => {
                        let mut subscriptions = serde_json::Map::new();
                        if let Some(left) = subscribed.filter(|left| *left != guild) {
                            // Otherwise Discord keeps sending the member list, typing and activity
                            // of every guild opened in this run.
                            subscriptions.insert(left.to_string(), json!({
                                "typing": false,
                                "activities": false,
                                "threads": false,
                                "channels": {},
                            }));
                        }
                        subscriptions.insert(guild.to_string(), json!({
                            "typing": true,
                            "activities": true,
                            "threads": true,
                            "channels": { channel.to_string(): ranges },
                        }));
                        subscribed = Some(guild);
                        let payload = json!({ "op": 37, "d": { "subscriptions": subscriptions } });
                        ws.send(WsMessage::text(payload.to_string())).await?;
                    }
                    Some(GatewayCommand::RequestMembers { guild, users }) => {
                        let payload = json!({
                            "op": 8,
                            "d": {
                                "guild_id": [guild.to_string()],
                                "user_ids": users.iter().map(Id::to_string).collect::<Vec<_>>(),
                                "presences": false,
                            }
                        });
                        ws.send(WsMessage::text(payload.to_string())).await?;
                    }
                    Some(GatewayCommand::SearchMembers { guild, query }) => {
                        let payload = json!({
                            "op": 8,
                            "d": { "guild_id": [guild.to_string()], "query": query, "limit": 10, "presences": true }
                        });
                        ws.send(WsMessage::text(payload.to_string())).await?;
                    }
                    Some(GatewayCommand::Presence { status, custom, activities }) => {
                        ws.send(WsMessage::text(presence(&status, custom.as_ref(), activities).to_string())).await?;
                    }
                    Some(GatewayCommand::VoiceState { guild, channel, self_mute, self_deaf }) => {
                        let payload = json!({
                            "op": 4,
                            "d": {
                                "guild_id": guild.map(|id| id.to_string()),
                                "channel_id": channel.map(|id| id.to_string()),
                                "self_mute": self_mute,
                                "self_deaf": self_deaf,
                                "self_video": false,
                            }
                        });
                        ws.send(WsMessage::text(payload.to_string())).await?;
                    }
                    Some(GatewayCommand::StreamCreate { guild, channel }) => {
                        let payload = json!({
                            "op": 18,
                            "d": {
                                "type": if guild.is_some() { "guild" } else { "call" },
                                "guild_id": guild.map(|id| id.to_string()),
                                "channel_id": channel.to_string(),
                                "preferred_region": null,
                            }
                        });
                        ws.send(WsMessage::text(payload.to_string())).await?;
                    }
                    Some(GatewayCommand::StreamSetPaused { key, paused }) => {
                        let payload = json!({ "op": 22, "d": { "stream_key": key, "paused": paused } });
                        ws.send(WsMessage::text(payload.to_string())).await?;
                    }
                    Some(GatewayCommand::StreamWatch { key }) => {
                        let payload = json!({ "op": 20, "d": { "stream_key": key } });
                        ws.send(WsMessage::text(payload.to_string())).await?;
                    }
                    Some(GatewayCommand::StreamDelete { key }) => {
                        let payload = json!({ "op": 19, "d": { "stream_key": key } });
                        ws.send(WsMessage::text(payload.to_string())).await?;
                    }
                    None => {
                        let _ = ws.close(None).await;
                        return Ok(Exit::Fatal("stopped".into()));
                    }
                }
            }
        }
    }
}

async fn send_heartbeat<S>(ws: &mut S, session: &Option<Session>) -> anyhow::Result<()>
where
    S: SinkExt<WsMessage> + Unpin,
    S::Error: std::error::Error + Send + Sync + 'static,
{
    let seq = session.as_ref().and_then(|s| s.seq);
    ws.send(WsMessage::text(json!({ "op": 1, "d": seq }).to_string())).await?;
    Ok(())
}

/// The account's status (op 3): the custom one and what it is doing travel as one list.
fn presence(status: &str, custom: Option<&CustomStatus>, activities: Vec<Value>) -> Value {
    let custom = custom.map(|custom| {
        let mut activity = json!({ "name": "Custom Status", "type": 4, "state": custom.text });
        if let Some(name) = &custom.emoji_name {
            activity["emoji"] = json!({ "id": custom.emoji_id.map(|id| id.to_string()), "name": name });
        }
        activity
    });
    let activities: Vec<Value> = custom.into_iter().chain(activities).collect();
    json!({ "op": 3, "d": { "status": status, "since": 0, "activities": activities, "afk": false } })
}

fn identify(token: &str, props: &ClientProps) -> Value {
    json!({
        "op": 2,
        "d": {
            "token": token,
            "capabilities": 0,
            "properties": props.properties(),
            "presence": { "status": "unknown", "since": 0, "activities": [], "afk": false },
            "compress": false,
            "client_state": { "guild_versions": {} },
        }
    })
}

/// READY parsed in one pass; if a field has a shape the model does not expect, each guild and
/// channel is parsed on its own and the ones that fail are skipped instead of losing everything.
fn parse_ready(text: &str) -> anyhow::Result<Ready> {
    match serde_json::from_str::<Ready>(text) {
        Ok(ready) => Ok(ready),
        Err(fast_error) => {
            // The slow way holds the whole READY as a tree, many times its size: worth knowing.
            crate::cache::debug_log(&format!("READY needed the lenient parse: {fast_error}"));
            let mut value: Value = serde_json::from_str(text)?;
            let object = value.as_object_mut().ok_or_else(|| anyhow!("READY is not an object"))?;
            let guilds = take_list::<RawGuild>(object.remove("guilds"));
            let private_channels = take_list::<Channel>(object.remove("private_channels"));
            let user_settings = object.remove("user_settings").and_then(|v| serde_json::from_value(v).ok());
            let mut ready: Ready = serde_json::from_value(value).map_err(|e| anyhow!("READY: {e} (first error: {fast_error})"))?;
            ready.guilds = guilds;
            ready.private_channels = private_channels;
            ready.user_settings = user_settings;
            Ok(ready)
        }
    }
}

fn take_list<T: DeserializeOwned>(value: Option<Value>) -> Vec<T> {
    match value {
        Some(Value::Array(items)) => items.into_iter().filter_map(|item| serde_json::from_value(item).ok()).collect(),
        _ => Vec::new(),
    }
}

fn dispatch(kind: &str, data: &str) -> Option<GatewayEvent> {
    fn parse<T: DeserializeOwned>(data: &str) -> Option<T> {
        serde_json::from_str(data).ok()
    }
    Some(match kind {
        "MESSAGE_CREATE" => GatewayEvent::MessageCreate(Box::new(parse(data)?)),
        "MESSAGE_UPDATE" => GatewayEvent::MessageUpdate(Box::new(parse(data)?)),
        "MESSAGE_DELETE" | "MESSAGE_DELETE_BULK" => GatewayEvent::MessageDelete(parse(data)?),
        "MESSAGE_REACTION_ADD" => GatewayEvent::ReactionAdd(parse(data)?),
        "MESSAGE_REACTION_REMOVE" => GatewayEvent::ReactionRemove(parse(data)?),
        "TYPING_START" => GatewayEvent::Typing(parse(data)?),
        "MESSAGE_ACK" => GatewayEvent::MessageAck(parse(data)?),
        "GUILD_CREATE" => GatewayEvent::GuildCreate(Box::new(parse(data)?)),
        "GUILD_UPDATE" => GatewayEvent::GuildUpdate(Box::new(parse(data)?)),
        "GUILD_DELETE" => GatewayEvent::GuildDelete(parse(data)?),
        "CHANNEL_CREATE" | "CHANNEL_UPDATE" => GatewayEvent::ChannelUpsert(Box::new(parse(data)?)),
        "CHANNEL_DELETE" => GatewayEvent::ChannelDelete(Box::new(parse(data)?)),
        "GUILD_ROLE_CREATE" | "GUILD_ROLE_UPDATE" => GatewayEvent::RoleUpsert(parse(data)?),
        "GUILD_ROLE_DELETE" => GatewayEvent::RoleDelete(parse(data)?),
        "GUILD_MEMBER_UPDATE" => GatewayEvent::MemberUpdate(parse(data)?),
        "VOICE_STATE_UPDATE" => GatewayEvent::VoiceStateUpdate(Box::new(parse(data)?)),
        "VOICE_SERVER_UPDATE" => GatewayEvent::VoiceServerUpdate(parse(data)?),
        "CALL_CREATE" | "CALL_UPDATE" => GatewayEvent::CallUpsert(Box::new(parse(data)?)),
        "CALL_DELETE" => GatewayEvent::CallDelete(parse(data)?),
        "VOICE_CHANNEL_EFFECT_SEND" => GatewayEvent::VoiceEffect(Box::new(parse(data)?)),
        "READY_SUPPLEMENTAL" => GatewayEvent::ReadySupplemental(Box::new(parse(data)?)),
        "PRESENCE_UPDATE" => GatewayEvent::Presence(Box::new(parse(data)?)),
        "GUILD_MEMBER_LIST_UPDATE" => GatewayEvent::MemberList(Box::new(parse(data)?)),
        "STREAM_CREATE" | "STREAM_UPDATE" => GatewayEvent::Stream(Box::new(parse(data)?)),
        "STREAM_SERVER_UPDATE" => GatewayEvent::StreamServer(parse(data)?),
        "STREAM_DELETE" => GatewayEvent::StreamDelete(parse(data)?),
        "USER_SETTINGS_UPDATE" => GatewayEvent::UserSettings(Box::new(parse(data)?)),
        "SESSIONS_REPLACE" => GatewayEvent::Sessions(parse(data)?),
        "GUILD_MEMBERS_CHUNK" => GatewayEvent::MembersChunk(Box::new(parse(data)?)),
        "RELATIONSHIP_ADD" => GatewayEvent::RelationshipAdd(Box::new(parse(data)?)),
        "RELATIONSHIP_UPDATE" => GatewayEvent::RelationshipUpdate(Box::new(parse(data)?)),
        "RELATIONSHIP_REMOVE" => GatewayEvent::RelationshipRemove(parse(data)?),
        "CHANNEL_RECIPIENT_ADD" => GatewayEvent::RecipientAdd(Box::new(parse(data)?)),
        "CHANNEL_RECIPIENT_REMOVE" => GatewayEvent::RecipientRemove(Box::new(parse(data)?)),
        "USER_GUILD_SETTINGS_UPDATE" => GatewayEvent::GuildSettingsUpdate(Box::new(parse(data)?)),
        "GUILD_EMOJIS_UPDATE" => GatewayEvent::GuildEmojis(Box::new(parse(data)?)),
        "GUILD_STICKERS_UPDATE" => GatewayEvent::GuildStickers(Box::new(parse(data)?)),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use flate2::Compression;
    use flate2::write::ZlibEncoder;

    use crate::discord::gateway::*;

    #[test]
    fn inflates_a_zlib_stream_across_messages() {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        let mut inflater = Inflater::new();
        for payload in [r#"{"op":10,"d":{"heartbeat_interval":41250}}"#, r#"{"op":11}"#] {
            let start = encoder.get_ref().len();
            encoder.write_all(payload.as_bytes()).unwrap();
            encoder.flush().unwrap();
            let chunk = encoder.get_ref()[start..].to_vec();
            let (a, b) = chunk.split_at(chunk.len() / 2);
            assert_eq!(inflater.push(a).unwrap(), None);
            assert_eq!(inflater.push(b).unwrap().as_deref(), Some(payload));
        }
    }

    #[test]
    fn the_custom_status_and_the_activities_go_together() {
        let custom = CustomStatus { text: Some("busy".into()), emoji_name: Some("🔥".into()), ..Default::default() };
        let game = json!({ "name": "Factorio", "type": 0 });
        let sent = presence("dnd", Some(&custom), vec![game.clone()]);
        assert_eq!((&sent["op"], &sent["d"]["status"]), (&json!(3), &json!("dnd")));
        let custom = json!({ "name": "Custom Status", "type": 4, "state": "busy", "emoji": { "id": null, "name": "🔥" } });
        assert_eq!(sent["d"]["activities"], json!([custom, game]));
        assert_eq!(presence("online", None, Vec::new())["d"]["activities"], json!([]));
    }

    #[test]
    fn ready_survives_one_bad_guild() {
        let text = r#"{"user":{"id":"1","username":"me"},"session_id":"s",
            "guilds":[{"id":"10","name":"ok"},{"id":{"bad":true}}],
            "private_channels":[{"id":"20","type":1}]}"#;
        let ready = parse_ready(text).unwrap();
        assert_eq!(ready.guilds.len(), 1);
        assert_eq!(ready.private_channels.len(), 1);
    }
}
