//! The Go Live connection: a second voice-gateway session that carries only the screen. It speaks
//! the voice protocol (websocket signalling, UDP media, DAVE end-to-end encryption) with the video
//! details the desktop client adds: a `screen` stream in IDENTIFY, H.264 in SELECT_PROTOCOL and the
//! stream's size and rate in VIDEO (op 12).

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::num::NonZeroU16;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::time::Duration;

use anyhow::{Context, anyhow, bail};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::UdpSocket;
use tokio::sync::mpsc::Receiver;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use crate::discord::model::Id;
use crate::stream::rtp::{self, Cipher, Packetizer};

/// Where the stream goes, from STREAM_CREATE and STREAM_SERVER_UPDATE.
#[derive(Clone, Debug)]
pub struct Target {
    pub endpoint: String,
    pub token: String,
    /// `rtc_server_id`: the stream's own voice "server".
    pub server_id: String,
    /// The main gateway session, the same one voice uses.
    pub session_id: String,
    pub me: Id,
}

/// One encoded access unit, prepared for DAVE (`rtp::prepare`), with where its units are and its
/// time on the 90 kHz clock.
pub struct Frame {
    pub data: Vec<u8>,
    pub spans: Vec<std::ops::Range<usize>>,
    pub timestamp: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct Video {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate: u32,
}

pub(crate) mod op {
    pub const IDENTIFY: u8 = 0;
    pub const SELECT_PROTOCOL: u8 = 1;
    pub const READY: u8 = 2;
    pub const HEARTBEAT: u8 = 3;
    pub const SESSION_DESCRIPTION: u8 = 4;
    pub const SPEAKING: u8 = 5;
    pub const HELLO: u8 = 8;
    pub const CLIENTS_CONNECT: u8 = 11;
    pub const VIDEO: u8 = 12;
    pub const CLIENT_DISCONNECT: u8 = 13;
    pub const MEDIA_SINK_WANTS: u8 = 15;
    pub const DAVE_PREPARE_TRANSITION: u8 = 21;
    pub const DAVE_EXECUTE_TRANSITION: u8 = 22;
    pub const DAVE_TRANSITION_READY: u8 = 23;
    pub const DAVE_PREPARE_EPOCH: u8 = 24;
    pub const MLS_EXTERNAL_SENDER: u8 = 25;
    pub const MLS_KEY_PACKAGE: u8 = 26;
    pub const MLS_PROPOSALS: u8 = 27;
    pub const MLS_COMMIT_WELCOME: u8 = 28;
    pub const MLS_ANNOUNCE_COMMIT_TRANSITION: u8 = 29;
    pub const MLS_WELCOME: u8 = 30;
    pub const MLS_INVALID_COMMIT_WELCOME: u8 = 31;
}

pub(crate) enum Incoming {
    Json(u8, Value),
    Binary(u8, Vec<u8>),
}

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// The voice websocket, version 8: the server numbers its messages and heartbeats acknowledge them.
pub(crate) struct Socket {
    pub(crate) ws: Ws,
    pub(crate) seq: i64,
}

impl Socket {
    pub(crate) async fn send(&mut self, op: u8, d: Value) -> anyhow::Result<()> {
        self.ws.send(WsMessage::text(json!({ "op": op, "d": d }).to_string())).await?;
        Ok(())
    }

    /// Client binary messages are the opcode and the payload, without a sequence number.
    async fn send_binary(&mut self, op: u8, payload: &[u8]) -> anyhow::Result<()> {
        let mut data = Vec::with_capacity(payload.len() + 1);
        data.push(op);
        data.extend_from_slice(payload);
        self.ws.send(WsMessage::binary(data)).await?;
        Ok(())
    }

    pub(crate) async fn next(&mut self) -> anyhow::Result<Option<Incoming>> {
        let message = self.ws.next().await.ok_or_else(|| anyhow!("The stream server closed the connection."))??;
        self.parse(message)
    }

    fn parse(&mut self, message: WsMessage) -> anyhow::Result<Option<Incoming>> {
        match message {
            WsMessage::Text(text) => {
                let value: Value = serde_json::from_str(&text)?;
                if let Some(seq) = value.get("seq").and_then(Value::as_i64) {
                    self.seq = seq;
                }
                let op = value.get("op").and_then(Value::as_u64).and_then(|op| u8::try_from(op).ok());
                Ok(op.map(|op| Incoming::Json(op, value.get("d").cloned().unwrap_or(Value::Null))))
            }
            // Server binary messages: sequence (u16), opcode (u8), payload.
            WsMessage::Binary(data) if data.len() >= 3 => {
                self.seq = i64::from(u16::from_be_bytes([data[0], data[1]]));
                Ok(Some(Incoming::Binary(data[2], data[3..].to_vec())))
            }
            WsMessage::Close(close) => {
                let code = close.as_ref().map(|c| u16::from(c.code)).unwrap_or(1000);
                bail!(closed(code))
            }
            _ => Ok(None),
        }
    }
}

fn closed(code: u16) -> String {
    match code {
        4014 | 4022 => t!("The stream was ended by Discord.").into(),
        4004 | 4006 => t!("Discord no longer accepts this stream session.").into(),
        4017 => t!("Discord requires end-to-end encryption for this stream.").into(),
        _ => t!("The stream server closed the connection ({code}).", code = code),
    }
}

pub(crate) fn id_of(value: &Value) -> Option<u64> {
    value.as_str().and_then(|s| s.parse().ok()).or_else(|| value.as_u64())
}

/// A random version 4 UUID, as the clients send for `rtc_connection_id`.
pub(crate) fn uuid() -> String {
    let mut bytes: [u8; 16] = rand::random();
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

/// Discord's IP discovery: the voice server answers with the address and port it sees.
pub(crate) async fn discover(udp: &UdpSocket, ssrc: u32) -> anyhow::Result<(String, u16)> {
    let mut request = [0u8; 74];
    request[0..2].copy_from_slice(&1u16.to_be_bytes());
    request[2..4].copy_from_slice(&70u16.to_be_bytes());
    request[4..8].copy_from_slice(&ssrc.to_be_bytes());
    let mut reply = [0u8; 74];
    for _ in 0..4 {
        udp.send(&request).await?;
        let Ok(received) = timeout(Duration::from_secs(2), udp.recv(&mut reply)).await else { continue };
        let length = received?;
        if length < 74 || u16::from_be_bytes([reply[0], reply[1]]) != 2 {
            continue;
        }
        let address = &reply[8..72];
        let end = address.iter().position(|&b| b == 0).unwrap_or(address.len());
        let address = std::str::from_utf8(&address[..end])?.parse::<IpAddr>()?;
        return Ok((address.to_string(), u16::from_be_bytes([reply[72], reply[73]])));
    }
    bail!("The stream server did not answer over UDP (a firewall may block it).")
}

/// DAVE, the end-to-end encryption of calls: the MLS group handshake and frame encryption. The
/// steps follow libdave's reference session manager: a commit or welcome is processed, its
/// transition prepared and announced ready (op 23), and the new key used once Discord executes
/// the transition (op 22).
pub(crate) struct Dave {
    session: Option<davey::DaveSession>,
    version: u16,
    user: u64,
    channel: u64,
    /// Protocol versions of transitions prepared but not executed yet.
    pending: HashMap<u16, u16>,
    /// The people in the stream's call, the only ones a commit may add to the group.
    pub(crate) users: HashSet<u64>,
}

impl Dave {
    pub(crate) async fn start(socket: &mut Socket, version: u16, user: u64, channel: u64) -> anyhow::Result<Self> {
        let mut dave = Self { session: None, version, user, channel, pending: HashMap::new(), users: HashSet::new() };
        dave.reinit(socket).await?;
        Ok(dave)
    }

    async fn reinit(&mut self, socket: &mut Socket) -> anyhow::Result<()> {
        match NonZeroU16::new(self.version) {
            Some(version) => {
                let package = match &mut self.session {
                    Some(session) => {
                        session.reinit(version, self.user, self.channel, None)?;
                        session.create_key_package()?
                    }
                    None => {
                        let mut session = davey::DaveSession::new(version, self.user, self.channel, None)?;
                        let package = session.create_key_package()?;
                        self.session = Some(session);
                        package
                    }
                };
                socket.send_binary(op::MLS_KEY_PACKAGE, &package).await?;
            }
            None => {
                if let Some(session) = &mut self.session {
                    session.reset()?;
                    session.set_passthrough_mode(true, Some(10));
                }
            }
        }
        Ok(())
    }

    /// Gets a transition's keys ready; transition 0 applies at once, others wait for Discord to
    /// execute them after everyone said they are ready.
    async fn prepare(&mut self, socket: &mut Socket, transition: u16, version: u16) -> anyhow::Result<()> {
        if let Some(session) = &mut self.session
            && let Err(error) = session.prepare_transition(transition, version)
        {
            // Never announce a key that is not there: start over with a new key package.
            return self.invalid(socket, transition, &format!("transition {transition} ({error:?})")).await;
        }
        if transition == 0 {
            self.version = version;
        } else {
            self.pending.insert(transition, version);
            socket.send(op::DAVE_TRANSITION_READY, json!({ "transition_id": transition })).await?;
        }
        Ok(())
    }

    async fn execute(&mut self, socket: &mut Socket, transition: u16) -> anyhow::Result<()> {
        if let Some(version) = self.pending.remove(&transition) {
            self.version = version;
        }
        if let Some(session) = &mut self.session
            && let Err(error) = session.execute_transition(transition)
        {
            // The key in use is not the group's: start over (frames are dropped meanwhile).
            crate::cache::debug_log(&format!("stream: DAVE execute transition {transition}: {error:?}"));
            self.reinit(socket).await?;
        }
        Ok(())
    }

    async fn invalid(&mut self, socket: &mut Socket, transition: u16, what: &str) -> anyhow::Result<()> {
        crate::cache::debug_log(&format!("stream: DAVE {what} rejected"));
        socket.send(op::MLS_INVALID_COMMIT_WELCOME, json!({ "transition_id": transition })).await?;
        self.reinit(socket).await
    }

    /// Handles one signalling message; `true` when someone new may be watching or the key
    /// changed, so a keyframe should go out.
    pub(crate) async fn handle(&mut self, socket: &mut Socket, message: Incoming) -> anyhow::Result<bool> {
        match message {
            Incoming::Json(op::CLIENTS_CONNECT, d) => {
                let joined: Vec<u64> = d["user_ids"].as_array().into_iter().flatten().filter_map(id_of).collect();
                crate::cache::debug_log(&format!("stream: {} viewer(s) connected", joined.len()));
                self.users.extend(joined);
                return Ok(true);
            }
            Incoming::Json(op::CLIENT_DISCONNECT, d) => {
                if let Some(user) = id_of(&d["user_id"]) {
                    self.users.remove(&user);
                }
            }
            Incoming::Json(op::DAVE_PREPARE_TRANSITION, d) => {
                let transition = d["transition_id"].as_u64().unwrap_or(0) as u16;
                let version = d["protocol_version"].as_u64().unwrap_or(0) as u16;
                crate::cache::debug_log(&format!("stream: DAVE prepare transition {transition} to version {version}"));
                self.prepare(socket, transition, version).await?;
            }
            Incoming::Json(op::DAVE_EXECUTE_TRANSITION, d) => {
                let transition = d["transition_id"].as_u64().unwrap_or(0) as u16;
                crate::cache::debug_log(&format!("stream: DAVE execute transition {transition}"));
                self.execute(socket, transition).await?;
                return Ok(true);
            }
            Incoming::Json(op::DAVE_PREPARE_EPOCH, d) if d["epoch"].as_u64() == Some(1) => {
                self.version = d["protocol_version"].as_u64().unwrap_or(0) as u16;
                crate::cache::debug_log(&format!("stream: DAVE new group, version {}", self.version));
                self.reinit(socket).await?;
            }
            Incoming::Binary(op::MLS_EXTERNAL_SENDER, payload) => {
                if let Some(session) = &mut self.session
                    && let Err(error) = session.set_external_sender(&payload)
                {
                    crate::cache::debug_log(&format!("stream: DAVE external sender: {error:?}"));
                }
            }
            Incoming::Binary(op::MLS_PROPOSALS, payload) if !payload.is_empty() => {
                let kind = if payload[0] == 1 { davey::ProposalsOperationType::REVOKE } else { davey::ProposalsOperationType::APPEND };
                let users: Vec<u64> = self.users.iter().copied().collect();
                let result = match &mut self.session {
                    Some(session) => session.process_proposals(kind, &payload[1..], Some(&users)).unwrap_or_else(|error| {
                        crate::cache::debug_log(&format!("stream: DAVE proposals: {error:?}"));
                        None
                    }),
                    None => None,
                };
                if let Some(answer) = result {
                    let mut data = answer.commit;
                    data.extend(answer.welcome.unwrap_or_default());
                    socket.send_binary(op::MLS_COMMIT_WELCOME, &data).await?;
                }
            }
            Incoming::Binary(op::MLS_ANNOUNCE_COMMIT_TRANSITION, payload) if payload.len() >= 2 => {
                let transition = u16::from_be_bytes([payload[0], payload[1]]);
                let result = self.session.as_mut().map(|session| session.process_commit(&payload[2..]));
                match result {
                    Some(Ok(true)) => self.prepare(socket, transition, self.version).await?,
                    Some(Err(error)) => self.invalid(socket, transition, &format!("commit ({error:?})")).await?,
                    _ => {}
                }
            }
            Incoming::Binary(op::MLS_WELCOME, payload) if payload.len() >= 2 => {
                let transition = u16::from_be_bytes([payload[0], payload[1]]);
                let result = self.session.as_mut().map(|session| session.process_welcome(&payload[2..], None));
                match result {
                    Some(Ok(())) => self.prepare(socket, transition, self.version).await?,
                    Some(Err(error)) => self.invalid(socket, transition, &format!("welcome ({error:?})")).await?,
                    None => {}
                }
            }
            _ => {}
        }
        Ok(false)
    }

    /// A frame from `user` as it was before end-to-end encryption; in the clear when the call
    /// does not use DAVE. `None` while there is no key for them yet or the frame does not open.
    pub(crate) fn decrypt(&mut self, user: u64, media: davey::MediaType, frame: &[u8]) -> Option<Vec<u8>> {
        if self.version == 0 {
            return Some(frame.to_vec());
        }
        let session = self.session.as_mut()?;
        session.decrypt(user, media, frame).ok()
    }

    /// Whether frames go out end-to-end encrypted now.
    fn encrypting(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.can_encrypt())
    }

    /// The frame as it may go out: end-to-end encrypted when the call uses DAVE, in the clear only
    /// when it does not (protocol version 0). `None` while DAVE has no key yet or encryption
    /// fails: the frame is dropped rather than sent readable to Discord's servers.
    fn encrypt<'a>(&mut self, frame: &'a [u8]) -> Option<std::borrow::Cow<'a, [u8]>> {
        if self.version == 0 {
            return Some(std::borrow::Cow::Borrowed(frame));
        }
        let session = self.session.as_mut().filter(|s| s.can_encrypt())?;
        match session.encrypt(davey::MediaType::VIDEO, davey::Codec::H264, frame) {
            Ok(sealed) => Some(sealed),
            Err(error) => {
                crate::cache::debug_log(&format!("stream: DAVE encrypt: {error:?}"));
                None
            }
        }
    }
}

/// Connects, streams `frames` until the channel closes or `stop` is set, and returns why it
/// ended. `live` is called once the server accepted the stream.
pub async fn run(
    target: Target,
    video: Video,
    mut frames: Receiver<Frame>,
    keyframe: Arc<AtomicBool>,
    loss: Arc<AtomicU32>,
    stop: Arc<tokio::sync::Notify>,
    live: impl FnOnce() + Send,
) -> anyhow::Result<()> {
    let endpoint = target.endpoint.trim_start_matches("wss://").trim_end_matches('/');
    let request = format!("wss://{endpoint}/?v=8").into_client_request()?;
    let (ws, _) = timeout(Duration::from_secs(15), tokio_tungstenite::connect_async(request))
        .await
        .map_err(|_| anyhow!("The stream server did not answer."))?
        .context("could not reach the stream server")?;
    let mut socket = Socket { ws, seq: -1 };
    socket
        .send(
            op::IDENTIFY,
            json!({
                "server_id": target.server_id,
                "user_id": target.me.to_string(),
                "session_id": target.session_id,
                "token": target.token,
                "video": true,
                "streams": [{ "type": "screen", "rid": "100", "quality": 100 }],
                "max_dave_protocol_version": davey::DAVE_PROTOCOL_VERSION,
            }),
        )
        .await?;

    // Messages that arrive before the handshake ends (who is in the call) are kept for later.
    let mut early = Vec::new();
    let handshake = async {
        let (mut hello, mut ready) = (None, None);
        while hello.is_none() || ready.is_none() {
            match socket.next().await? {
                Some(Incoming::Json(op::HELLO, d)) => hello = d["heartbeat_interval"].as_f64(),
                Some(Incoming::Json(op::READY, d)) => ready = Some(d),
                Some(other) => early.push(other),
                None => {}
            }
        }
        anyhow::Ok((hello.unwrap_or(13_750.0), ready.unwrap_or_default()))
    };
    let (interval, ready) = timeout(Duration::from_secs(15), handshake).await.map_err(|_| anyhow!("The stream server did not start the session."))??;

    let audio_ssrc = ready["ssrc"].as_u64().ok_or_else(|| anyhow!("no ssrc in READY"))? as u32;
    let first = ready["streams"].as_array().and_then(|s| s.first()).cloned().unwrap_or_default();
    let ssrc = |key: &str, fallback: u32| first[key].as_u64().map(|v| v as u32).filter(|v| *v != 0).unwrap_or(fallback);
    let (video_ssrc, rtx_ssrc) = (ssrc("ssrc", audio_ssrc + 1), ssrc("rtx_ssrc", audio_ssrc + 2));
    let ip: IpAddr = ready["ip"].as_str().unwrap_or_default().parse().context("READY ip")?;
    let port = ready["port"].as_u64().unwrap_or(0) as u16;
    let offered: Vec<&str> = ready["modes"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let mode = *Cipher::MODES.iter().find(|m| offered.contains(m)).ok_or_else(|| anyhow!("no common encryption mode in {offered:?}"))?;

    let udp = UdpSocket::bind("0.0.0.0:0").await?;
    udp.connect((ip, port)).await?;
    // The same socket for the thread that spreads the frames' packets out.
    let udp = udp.into_std()?;
    let pacer = Pacer::start(udp.try_clone()?, video.bitrate);
    let udp = UdpSocket::from_std(udp)?;
    let (address, external_port) = discover(&udp, audio_ssrc).await?;
    socket
        .send(
            op::SELECT_PROTOCOL,
            json!({
                "protocol": "udp",
                "data": { "address": address, "port": external_port, "mode": mode },
                "codecs": [
                    { "name": "opus", "type": "audio", "priority": 1000, "payload_type": rtp::OPUS_PAYLOAD_TYPE },
                    {
                        "name": "H264", "type": "video", "priority": 1000,
                        "payload_type": rtp::H264_PAYLOAD_TYPE, "rtx_payload_type": rtp::H264_RTX_PAYLOAD_TYPE,
                        "encode": true, "decode": true,
                    },
                ],
                "rtc_connection_id": uuid(),
            }),
        )
        .await?;
    let description = timeout(Duration::from_secs(15), async {
        loop {
            match socket.next().await? {
                Some(Incoming::Json(op::SESSION_DESCRIPTION, d)) => break anyhow::Ok(d),
                Some(other) => early.push(other),
                None => {}
            }
        }
    })
    .await
    .map_err(|_| anyhow!("The stream server did not send its keys."))??;
    let key: Vec<u8> = description["secret_key"].as_array().into_iter().flatten().filter_map(|b| b.as_u64().map(|b| b as u8)).collect();
    let chosen = description["mode"].as_str().unwrap_or(mode);
    let cipher = Cipher::new(chosen, &key)?;
    let mut packetizer = Packetizer::new(video_ssrc, cipher);
    packetizer.resend_on(rtx_ssrc);

    // A stream's DAVE group is keyed by its server id minus one, as the desktop client does.
    let version = description["dave_protocol_version"].as_u64().unwrap_or(0) as u16;
    crate::cache::debug_log(&format!(
        "stream: connected to {endpoint}; ssrc audio {audio_ssrc} video {video_ssrc} rtx {rtx_ssrc}; {chosen}; DAVE version {version}; video codec {}",
        description["video_codec"].as_str().unwrap_or("?"),
    ));
    let group = target.server_id.parse::<u64>().context("rtc_server_id")?.saturating_sub(1);
    let mut dave = Dave::start(&mut socket, version, target.me.0, group).await?;
    for message in early {
        dave.handle(&mut socket, message).await?;
    }

    socket
        .send(
            op::VIDEO,
            json!({
                "audio_ssrc": audio_ssrc,
                "video_ssrc": video_ssrc,
                "rtx_ssrc": rtx_ssrc,
                "streams": [{
                    "type": "video", "rid": "100", "ssrc": video_ssrc, "active": true, "quality": 100,
                    "rtx_ssrc": rtx_ssrc, "max_bitrate": video.bitrate, "max_framerate": video.fps,
                    "max_resolution": { "type": "fixed", "width": video.width, "height": video.height },
                }],
            }),
        )
        .await?;
    socket.send(op::SPEAKING, json!({ "speaking": 2, "delay": 0, "ssrc": audio_ssrc })).await?;
    keyframe.store(true, Ordering::Relaxed);
    live();

    let mut heartbeat = tokio::time::interval(Duration::from_millis(interval.max(1000.0) as u64));
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // Sender reports every few seconds; the counts behind the log line every half minute.
    let mut reports = tokio::time::interval(Duration::from_secs(3));
    reports.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut stats = Stats::default();
    let mut encrypting = dave.encrypting();
    let mut datagram = vec![0u8; 2048];
    let mut failures = 0;
    loop {
        tokio::select! {
            () = stop.notified() => {
                let _ = socket.ws.close(None).await;
                return Ok(());
            }
            _ = heartbeat.tick() => {
                let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
                socket.send(op::HEARTBEAT, json!({ "t": nonce, "seq_ack": socket.seq })).await?;
            }
            message = socket.next() => {
                if let Some(message) = message? && dave.handle(&mut socket, message).await? {
                    keyframe.store(true, Ordering::Relaxed);
                }
                if dave.encrypting() != encrypting {
                    encrypting = !encrypting;
                    crate::cache::debug_log(&format!("stream: DAVE {}", if encrypting { "encrypting frames" } else { "not encrypting" }));
                    // Viewers can only start from a keyframe under the new key.
                    keyframe.store(true, Ordering::Relaxed);
                }
            }
            frame = frames.recv() => {
                let Some(frame) = frame else { return Ok(()) };
                stats.frames += 1;
                let Some(sealed) = dave.encrypt(&frame.data) else {
                    // Viewers need a keyframe under the key once it is there.
                    stats.dropped += 1;
                    keyframe.store(true, Ordering::Relaxed);
                    continue;
                };
                pacer.send(packetizer.packets(&sealed, &frame.spans, frame.timestamp)?);
                stats.encrypted += u64::from(matches!(sealed, std::borrow::Cow::Owned(_)));
            }
            _ = reports.tick() => {
                if let Some(report) = packetizer.sender_report()? {
                    udp.send(&report).await?;
                }
                if stats.logged.elapsed() >= Duration::from_secs(30) {
                    stats.log(&packetizer);
                }
            }
            received = udp.recv(&mut datagram) => {
                match received {
                    Ok(length) => {
                        failures = 0;
                        for lost in stats.read(&datagram[..length], &packetizer, video_ssrc, &keyframe, &loss) {
                            if let Some(packet) = packetizer.resend(lost) {
                                // Lost again if it can't go out now: the server asks again.
                                let _ = udp.try_send(&packet?);
                                stats.resent += 1;
                            }
                        }
                    }
                    // Windows reports a router's "unreachable" about an earlier packet here; one
                    // is not the end of the stream, a row of them is.
                    Err(error) => {
                        failures += 1;
                        if failures == 1 {
                            crate::cache::debug_log(&format!("stream: receiving: {error}"));
                        }
                        if failures > 100 {
                            return Err(error).context("The connection to the stream server was lost");
                        }
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                }
            }
        }
    }
}

/// Sends the frames' packets a few at a time. A keyframe is a hundred packets or more, and sent
/// in one go they overflow the queue of a slow uplink or a Wi-Fi router: part of every keyframe
/// is lost and viewers never see a picture.
struct Pacer {
    packets: std::sync::mpsc::Sender<Vec<Vec<u8>>>,
    /// Bytes waiting to go out.
    waiting: Arc<AtomicUsize>,
}

/// How much faster than the stream's bitrate its packets go out, as WebRTC does.
const PACE: u32 = 3;

impl Pacer {
    /// `udp` is non-blocking. The thread ends once the pacer is dropped.
    fn start(udp: std::net::UdpSocket, bitrate: u32) -> Self {
        let (packets, queue) = std::sync::mpsc::channel::<Vec<Vec<u8>>>();
        let waiting = Arc::new(AtomicUsize::new(0));
        let left = waiting.clone();
        // A thread, not a task: the runtime's timers are too coarse on Windows (15 ms).
        let spawned = std::thread::Builder::new().name("stream-pacer".into()).spawn(move || {
            let per_ms = (bitrate as usize / 8 / 1000 * PACE as usize).max(1300);
            let mut reported = false;
            let mut budget = 0;
            while let Ok(first) = queue.recv() {
                for packet in first {
                    if budget < packet.len() {
                        std::thread::sleep(Duration::from_millis(1));
                        // Never more than a tenth of a second behind.
                        budget = per_ms.max(left.load(Ordering::Relaxed) / 100) + packet.len();
                    }
                    budget -= packet.len();
                    let mut result = udp.send(&packet);
                    if result.as_ref().is_err_and(|error| error.kind() == std::io::ErrorKind::WouldBlock) {
                        std::thread::sleep(Duration::from_millis(1));
                        result = udp.send(&packet);
                    }
                    left.fetch_sub(packet.len(), Ordering::Relaxed);
                    if let Err(error) = result
                        && !std::mem::replace(&mut reported, true)
                    {
                        crate::cache::debug_log(&format!("stream: sending: {error}"));
                    }
                }
            }
        });
        if let Err(error) = spawned {
            crate::cache::debug_log(&format!("stream pacer thread: {error}"));
        }
        Self { packets, waiting }
    }

    fn send(&self, packets: Vec<Vec<u8>>) {
        self.waiting.fetch_add(packets.iter().map(Vec::len).sum(), Ordering::Relaxed);
        let _ = self.packets.send(packets);
    }
}

/// What the stream sent and heard, for the log: the first proof that the server gets the video
/// is its receiver report about the video SSRC.
struct Stats {
    frames: u64,
    encrypted: u64,
    /// Held back because end-to-end encryption had no key yet.
    dropped: u64,
    keyframe_requests: u64,
    /// Lost packets sent again.
    resent: u64,
    reported: bool,
    logged: std::time::Instant,
}

impl Default for Stats {
    fn default() -> Self {
        Self { frames: 0, encrypted: 0, dropped: 0, keyframe_requests: 0, resent: 0, reported: false, logged: std::time::Instant::now() }
    }
}

impl Stats {
    /// RTCP from the server (RTP from others is not for a stream and is ignored).
    /// `loss` gets each receiver report's fraction lost (low byte) and a count of reports (the
    /// rest), for the encoder's bitrate control. Returns the packets the server says got lost.
    fn read(&mut self, datagram: &[u8], packetizer: &Packetizer, ssrc: u32, keyframe: &AtomicBool, loss: &AtomicU32) -> Vec<u16> {
        if datagram.len() < 8 || !(200..=206).contains(&datagram[1]) {
            return Vec::new();
        }
        let Some(plain) = packetizer.cipher().open(datagram, 8) else { return Vec::new() };
        let feedback = rtp::feedback(&plain, ssrc);
        if feedback.keyframe {
            self.keyframe_requests += 1;
            keyframe.store(true, Ordering::Relaxed);
        }
        if let Some((fraction, _, _)) = feedback.received {
            let count = (loss.load(Ordering::Relaxed) >> 8).wrapping_add(1) & 0x00ff_ffff;
            loss.store((count << 8) | u32::from(fraction), Ordering::Relaxed);
        }
        if let Some((fraction, lost, highest)) = feedback.received
            && !self.reported
        {
            self.reported = true;
            crate::cache::debug_log(&format!(
                "stream: the server receives the video (highest sequence {highest}, {lost} lost, {:.0}% recent loss)",
                f64::from(fraction) / 2.56
            ));
        }
        feedback.lost
    }

    fn log(&mut self, packetizer: &Packetizer) {
        crate::cache::debug_log(&format!(
            "stream: {} frames ({} end-to-end encrypted, {} held back without a key), {} packets, {} KB sent; {} lost packets sent again, {} keyframe requests",
            self.frames,
            self.encrypted,
            self.dropped,
            packetizer.sent_packets,
            packetizer.sent_bytes / 1024,
            self.resent,
            self.keyframe_requests,
        ));
        self.logged = std::time::Instant::now();
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};

    use crate::stream::connection::{Dave, uuid};

    fn dave(version: u16) -> Dave {
        Dave { session: None, version, user: 1, channel: 2, pending: HashMap::new(), users: HashSet::new() }
    }

    #[test]
    fn frames_never_go_out_in_the_clear_when_the_call_uses_dave() {
        let frame = [0, 0, 0, 1, 0x65, 1, 2, 3];
        assert!(dave(1).encrypt(&frame).is_none(), "no session");
        let mut waiting = dave(1);
        waiting.session = Some(davey::DaveSession::new(std::num::NonZeroU16::new(1).unwrap(), 1, 2, None).unwrap());
        assert!(waiting.encrypt(&frame).is_none(), "no key yet");
        assert_eq!(dave(0).encrypt(&frame).as_deref(), Some(&frame[..]), "a call without DAVE");
    }

    #[test]
    fn connection_ids_are_version_4_uuids() {
        let id = uuid();
        assert_eq!(id.len(), 36);
        assert_eq!(id.as_bytes()[14], b'4');
        assert!(matches!(id.as_bytes()[19], b'8' | b'9' | b'a' | b'b'));
    }
}
