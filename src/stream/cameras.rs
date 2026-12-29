//! The cameras of a call. Their video comes over the call's own voice connection, which is
//! songbird's: it hands over what is about video (`VideoSink`) and this module makes pictures of
//! it. Only the cameras the app is drawing are asked for and decoded; the rest cost nothing, not
//! even their download.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use songbird::driver::video::{VideoLink, VideoSink};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::discord::model::Id;
use crate::stream::Preview;
use crate::stream::connection::id_of;
use crate::stream::incoming::IncomingVideo;
use crate::stream::receive;
use crate::stream::rtp::{self, Cipher, Packetizer};

/// Packets waiting to be read: a keyframe of several cameras at once.
const PACKET_QUEUE: usize = 2048;
/// How often it is checked which cameras are drawn.
const LOOK: Duration = Duration::from_millis(200);
/// How often the server hears how each video arrives.
const REPORT: Duration = Duration::from_secs(1);

/// The cameras of one call, as the app sees them.
#[derive(Default)]
pub struct Cameras(Mutex<BTreeMap<Id, Arc<Preview>>>);

impl std::fmt::Debug for Cameras {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Cameras")
    }
}

impl Cameras {
    /// Where `user`'s camera shows. Asking it for pictures (`Preview::want`) is what brings them.
    pub fn of(&self, user: Id) -> Arc<Preview> {
        self.0.lock().expect("cameras lock").entry(user).or_default().clone()
    }

    /// The cameras being drawn now.
    fn drawn(&self) -> BTreeMap<Id, Arc<Preview>> {
        let all = self.0.lock().expect("cameras lock");
        all.iter().filter(|(_, preview)| preview.wanted_width().is_some()).map(|(user, preview)| (*user, preview.clone())).collect()
    }
}

/// What the voice connection says about video, on its way to `read`.
enum Said {
    Connecting,
    Connected(VideoLink),
    Signal(Value),
}

/// songbird's end: it only passes things on, as it runs between two packets of the call's sound.
struct Sink {
    said: mpsc::UnboundedSender<Said>,
    packets: mpsc::Sender<Vec<u8>>,
    /// Some camera is being read; otherwise packets are dropped right here.
    reading: Arc<AtomicBool>,
}

impl VideoSink for Sink {
    fn connecting(&self) {
        let _ = self.said.send(Said::Connecting);
    }

    fn connected(&self, link: VideoLink) {
        let _ = self.said.send(Said::Connected(link));
    }

    fn signal(&self, data: Value) {
        let _ = self.said.send(Said::Signal(data));
    }

    fn packet(&self, packet: &[u8]) {
        if self.reading.load(Ordering::Relaxed) && !receive::is_rtcp(packet) {
            // With the queue full the packet is lost, and the video starts over from a keyframe.
            let _ = self.packets.try_send(packet.to_vec());
        }
    }
}

/// Reads a call's cameras until dropped.
pub struct Reader(JoinHandle<()>);

impl Drop for Reader {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Starts reading `cameras`; the sink goes in the voice connection's configuration.
pub fn start(cameras: Arc<Cameras>) -> (Reader, Arc<dyn VideoSink>) {
    let (said, heard) = mpsc::unbounded_channel();
    let (packets, waiting) = mpsc::channel(PACKET_QUEUE);
    let reading = Arc::new(AtomicBool::new(false));
    let task = tokio::spawn(read(cameras, heard, waiting, reading.clone()));
    (Reader(task), Arc::new(Sink { said, packets, reading }))
}

/// Everyone's video as the server describes it.
#[derive(Default)]
struct Senders(HashMap<u64, Vec<Sending>>);

/// One size of someone's camera (clients may send a big and a small one).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Sending {
    ssrc: u32,
    quality: u64,
    active: bool,
}

impl Senders {
    /// A VIDEO message: someone's camera went on, changed or went off.
    fn note(&mut self, d: &Value) {
        let Some(user) = id_of(&d["user_id"]) else { return };
        let ssrc = |value: &Value| value.as_u64().and_then(|ssrc| u32::try_from(ssrc).ok()).filter(|ssrc| *ssrc != 0);
        let mut sending: Vec<Sending> = d["streams"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|stream| {
                Some(Sending { ssrc: ssrc(&stream["ssrc"])?, quality: stream["quality"].as_u64().unwrap_or(100), active: stream["active"].as_bool().unwrap_or(true) })
            })
            .collect();
        let main = ssrc(&d["video_ssrc"]);
        match main {
            // Older clients name only the one.
            Some(ssrc) if sending.is_empty() => sending.push(Sending { ssrc, quality: 100, active: true }),
            Some(_) => {}
            // No video SSRC: the camera is off, whatever its sizes say.
            None => sending.iter_mut().for_each(|sending| sending.active = false),
        }
        self.0.insert(user, sending);
    }

    /// The SSRC of `user`'s camera at its best, while it is on.
    fn best(&self, user: Id) -> Option<u32> {
        self.0.get(&user.0)?.iter().filter(|sending| sending.active).max_by_key(|sending| sending.quality).map(|sending| sending.ssrc)
    }

    /// MEDIA_SINK_WANTS: `ssrcs` at full quality and every other camera not at all. "any" is
    /// what holds for the ones not named, sound included, so it stays at full.
    fn wants(&self, ssrcs: &[u32]) -> Value {
        let mut wants = json!({ "any": 100 });
        for sending in self.0.values().flatten() {
            wants[sending.ssrc.to_string()] = json!(if ssrcs.contains(&sending.ssrc) { 100 } else { 0 });
        }
        wants
    }
}

/// A connection's keys and its way out.
struct Connected {
    link: VideoLink,
    cipher: Cipher,
    rtcp: Packetizer,
}

impl Connected {
    fn new(link: VideoLink) -> anyhow::Result<Self> {
        let mode = link.mode.to_request_str();
        Ok(Self { cipher: Cipher::new(mode, &link.key)?, rtcp: Packetizer::new(link.ssrc, Cipher::new(mode, &link.key)?), link })
    }

    fn send(&mut self, rtcp: Vec<u8>) {
        if let Ok(sealed) = self.rtcp.rtcp(rtcp) {
            let _ = self.link.send(&sealed);
        }
    }
}

async fn read(cameras: Arc<Cameras>, mut heard: mpsc::UnboundedReceiver<Said>, mut packets: mpsc::Receiver<Vec<u8>>, reading: Arc<AtomicBool>) {
    let mut connected: Option<Connected> = None;
    let mut senders = Senders::default();
    // The videos being read, by their SSRC.
    let mut videos: HashMap<u32, (Id, IncomingVideo)> = HashMap::new();
    let mut wanted: Option<Value> = None;
    // Without a decoder there is nothing to try again.
    let mut no_decoder = false;
    let mut look = tokio::time::interval(LOOK);
    look.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut reported = Instant::now();
    loop {
        tokio::select! {
            said = heard.recv() => match said {
                Some(Said::Connecting) => {
                    connected = None;
                    senders = Senders::default();
                    videos.clear();
                    wanted = None;
                }
                Some(Said::Connected(link)) => match Connected::new(link) {
                    Ok(link) => connected = Some(link),
                    Err(error) => crate::cache::debug_log(&format!("cameras: {error:#}")),
                },
                Some(Said::Signal(d)) => senders.note(&d),
                None => return,
            },
            Some(packet) = packets.recv() => {
                if let Some(connected) = &connected {
                    take(connected, &mut videos, &packet);
                }
                // Losses are noticed as packets come; the rest is up to the next look.
                if let Some(connected) = &mut connected {
                    ask_for_keyframes(connected, &mut videos);
                }
                continue;
            }
            _ = look.tick() => {}
        }
        let Some(connected) = &mut connected else {
            reading.store(false, Ordering::Relaxed);
            continue;
        };
        let drawn = if no_decoder { BTreeMap::new() } else { cameras.drawn() };
        let mut now: HashMap<u32, (Id, Arc<Preview>)> = HashMap::new();
        for (user, preview) in drawn {
            if let Some(ssrc) = senders.best(user) {
                now.insert(ssrc, (user, preview));
            }
        }
        videos.retain(|ssrc, (user, video)| {
            if let Some(failure) = video.failure() {
                crate::cache::debug_log(&format!("cameras: {failure}"));
                no_decoder = true;
                return false;
            }
            let stays = now.contains_key(ssrc);
            if !stays {
                // Turned on again, it does not start with an old picture.
                cameras.of(*user).clear();
                crate::cache::debug_log(&format!("cameras: {user} done: {}", video.summary()));
            }
            stays
        });
        for (ssrc, (user, preview)) in &now {
            if !videos.contains_key(ssrc) && !no_decoder {
                match IncomingVideo::start(preview.clone(), |_, _| {}) {
                    Ok(video) => drop(videos.insert(*ssrc, (*user, video))),
                    Err(error) => crate::cache::debug_log(&format!("cameras: {error:#}")),
                }
            }
        }
        reading.store(!videos.is_empty(), Ordering::Relaxed);
        let ssrcs: Vec<u32> = videos.keys().copied().collect();
        let wants = senders.wants(&ssrcs);
        // Said again when it changes; with no camera in the call there is nothing to say.
        if wanted.as_ref() != Some(&wants) && (wanted.is_some() || !senders.0.is_empty()) {
            connected.link.want(&wants);
            wanted = Some(wants);
        }
        ask_for_keyframes(connected, &mut videos);
        if reported.elapsed() >= REPORT {
            reported = Instant::now();
            let own = connected.link.ssrc;
            for (ssrc, (_, video)) in &mut videos {
                if let Some(report) = video.report(own, *ssrc) {
                    connected.send(report);
                }
            }
        }
    }
}

fn take(connected: &Connected, videos: &mut HashMap<u32, (Id, IncomingVideo)>, packet: &[u8]) {
    let Some(plain) = receive::clear_len(packet).and_then(|clear| connected.cipher.open(packet, clear)) else { return };
    let Some(packet) = receive::parse(&plain) else { return };
    if packet.payload_type != rtp::H264_PAYLOAD_TYPE {
        // Retransmissions, which this side never asks for.
        return;
    }
    let Some((user, video)) = videos.get_mut(&packet.ssrc) else { return };
    let user = user.0;
    if let Err(error) = video.push(&packet, |frame| connected.link.decrypt(user, frame)) {
        // The next look starts it again.
        crate::cache::debug_log(&format!("cameras: {error:#}"));
        videos.remove(&packet.ssrc);
    }
}

fn ask_for_keyframes(connected: &mut Connected, videos: &mut HashMap<u32, (Id, IncomingVideo)>) {
    let own = connected.link.ssrc;
    for (ssrc, (_, video)) in videos {
        if video.keyframe_due() {
            connected.send(receive::picture_loss(own, *ssrc));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU64;

    use futures_util::{SinkExt, StreamExt};
    use songbird::driver::{DecodeConfig, DecodeMode};
    use songbird::id::{ChannelId, GuildId, UserId};
    use songbird::{Config, ConnectionInfo, Driver};
    use tokio::net::{TcpListener, TcpStream, UdpSocket};
    use tokio_tungstenite::WebSocketStream;
    use tokio_tungstenite::tungstenite::Message;

    use crate::stream::cameras::*;
    use crate::stream::connection::op;
    use crate::stream::encoder::{Choice, Encoder, Settings};

    fn video(user: &str, video_ssrc: u32, streams: Value) -> Value {
        json!({ "user_id": user, "audio_ssrc": 10, "video_ssrc": video_ssrc, "streams": streams })
    }

    #[test]
    fn the_best_size_of_a_camera_that_is_on_is_read() {
        let mut senders = Senders::default();
        let sizes = json!([
            { "type": "video", "rid": "50", "ssrc": 21, "quality": 50, "active": true },
            { "type": "video", "rid": "100", "ssrc": 20, "quality": 100, "active": true },
        ]);
        senders.note(&video("7", 20, sizes.clone()));
        senders.note(&video("8", 30, json!([])));
        assert_eq!((senders.best(Id(7)), senders.best(Id(8)), senders.best(Id(9))), (Some(20), Some(30), None));
        // The big size is off: the small one is what there is.
        let mut small = sizes.clone();
        small[1]["active"] = json!(false);
        senders.note(&video("7", 20, small));
        assert_eq!(senders.best(Id(7)), Some(21));
        // The camera goes off.
        senders.note(&video("7", 0, sizes));
        assert_eq!(senders.best(Id(7)), None);
    }

    #[test]
    fn only_cameras_being_drawn_are_asked_for() {
        let mut senders = Senders::default();
        assert_eq!(senders.wants(&[]), json!({ "any": 100 }));
        senders.note(&video("7", 20, json!([])));
        senders.note(&video("8", 30, json!([])));
        assert_eq!(senders.wants(&[30]), json!({ "any": 100, "20": 0, "30": 100 }));

        let cameras = Cameras::default();
        cameras.of(Id(7));
        cameras.of(Id(8)).want(320);
        assert_eq!(cameras.drawn().into_keys().collect::<Vec<_>>(), [Id(8)]);
    }

    /// The next message with `op` from the client, past the others (heartbeats, speaking).
    async fn next(ws: &mut WebSocketStream<TcpStream>, op: u8) -> Value {
        loop {
            let message = ws.next().await.expect("the client left").expect("a message");
            let Message::Text(text) = message else { continue };
            let value: Value = serde_json::from_str(&text).unwrap();
            if value["op"] == op {
                return value["d"].clone();
            }
        }
    }

    async fn say(ws: &mut WebSocketStream<TcpStream>, op: u8, d: Value) {
        ws.send(Message::text(json!({ "op": op, "d": d }).to_string())).await.unwrap();
    }

    /// A camera's video: a gray picture, `frames` times, each a keyframe.
    fn gray(frames: i64) -> anyhow::Result<Vec<Vec<u8>>> {
        let (width, height) = (320usize, 240usize);
        let mut encoder = Encoder::new(Choice::Software, Settings { width: 320, height: 240, fps: 30, bitrate: 500_000 }, &[])?;
        let mut nv12 = vec![180u8; width * height];
        nv12.resize(width * height * 3 / 2, 128);
        let mut out = Vec::new();
        for n in 0..frames {
            out.extend(encoder.encode(&nv12, true, n * 333_333)?.into_iter().map(|frame| frame.data));
        }
        Ok(out)
    }

    /// The whole way of a camera, against a voice server made here: songbird connects to it as to
    /// Discord's and asks for video, and what the server then sends becomes a picture. Without
    /// end-to-end encryption, whose group needs more than one end.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_camera_comes_through_the_calls_connection() {
        const CAMERA: u32 = 777;
        let key = [9u8; 32];
        let mode = Cipher::MODES[0];
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("ws://{}", listener.local_addr().unwrap());
        let port = udp.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            let identify = next(&mut ws, op::IDENTIFY).await;
            assert_eq!((&identify["video"], &identify["streams"][0]["type"]), (&json!(true), &json!("video")));
            say(&mut ws, op::HELLO, json!({ "heartbeat_interval": 5000.0 })).await;
            say(&mut ws, op::READY, json!({ "ssrc": 1, "ip": "127.0.0.1", "port": port, "modes": [mode] })).await;
            let mut packet = [0u8; 2048];
            let (length, client) = udp.recv_from(&mut packet).await.unwrap();
            assert_eq!(length, 74);
            let mut answer = [0u8; 74];
            answer[..2].copy_from_slice(&2u16.to_be_bytes());
            answer[2..4].copy_from_slice(&70u16.to_be_bytes());
            answer[8..17].copy_from_slice(b"127.0.0.1");
            answer[72..].copy_from_slice(&client.port().to_be_bytes());
            udp.send_to(&answer, client).await.unwrap();
            let select = next(&mut ws, op::SELECT_PROTOCOL).await;
            assert_eq!(select["data"]["port"], client.port());
            let decoded: Vec<&Value> = select["codecs"].as_array().unwrap().iter().filter(|codec| codec["decode"] == true).collect();
            assert_eq!((decoded.len(), &decoded[0]["name"]), (1, &json!("H264")));
            // Who has a camera on comes at any time, also before the keys.
            say(&mut ws, op::VIDEO, video("7", CAMERA, json!([]))).await;
            say(&mut ws, op::SESSION_DESCRIPTION, json!({ "mode": mode, "secret_key": key, "dave_protocol_version": 0 })).await;

            // The one drawn is asked for, and then a keyframe of it.
            while next(&mut ws, op::MEDIA_SINK_WANTS).await[CAMERA.to_string()] != 100 {}
            let cipher = Cipher::new(mode, &key).unwrap();
            loop {
                let (length, _) = udp.recv_from(&mut packet).await.unwrap();
                if receive::is_rtcp(&packet[..length]) && packet[1] == 206 {
                    let plain = cipher.open(&packet[..length], 8).expect("the request opens");
                    assert_eq!(plain, receive::picture_loss(1, CAMERA));
                    // Its nonce is not one the call's sound may use.
                    assert_eq!(packet[length - 4] & 0x80, 0);
                    break;
                }
            }
            let frames = match gray(20) {
                Ok(frames) => frames,
                Err(error) => {
                    // Windows Server without Media Foundation: no picture to make or to read.
                    eprintln!("no encoder here, the picture is not checked: {error:#}");
                    return (ws, false);
                }
            };
            let mut packetizer = Packetizer::new(CAMERA, Cipher::new(mode, &key).unwrap());
            for (n, frame) in frames.iter().enumerate() {
                let (frame, spans) = rtp::prepare(frame);
                for packet in packetizer.packets(&frame, &spans, 3000 * n as u32).unwrap() {
                    udp.send_to(&packet, client).await.unwrap();
                }
                tokio::time::sleep(Duration::from_millis(33)).await;
            }
            (ws, true)
        });

        let cameras = Arc::new(Cameras::default());
        let (_reader, sink) = start(cameras.clone());
        let mut driver = Driver::new(Config::default().decode_mode(DecodeMode::Decode(DecodeConfig::default())).video(sink));
        let id = |id: u64| NonZeroU64::new(id).unwrap();
        let info = ConnectionInfo {
            channel_id: ChannelId::from(id(3)),
            endpoint,
            guild_id: GuildId::from(id(2)),
            session_id: "session".into(),
            token: "token".into(),
            user_id: UserId::from(id(5)),
        };
        driver.connect(info).await.expect("connected");
        let camera = cameras.of(Id(7));
        let begin = Instant::now();
        let picture = loop {
            // Drawn all along, as a view does.
            camera.want(320);
            if let Some(picture) = camera.newer_than(0) {
                break Some(picture);
            }
            if begin.elapsed() > Duration::from_secs(15) {
                break None;
            }
            if server.is_finished() && begin.elapsed() > Duration::from_secs(5) {
                break None;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        let (_ws, sent) = tokio::time::timeout(Duration::from_secs(10), server).await.expect("the server is done").expect("what the client said");
        driver.leave();
        if sent {
            let picture = picture.expect("a picture");
            assert_eq!((picture.width, picture.height), (320, 240));
            // 180 in limited-range luma, without color.
            assert!(picture.rgba[..3].iter().all(|channel| (185..=196).contains(channel)), "{:?}", &picture.rgba[..4]);
        }
    }
}
