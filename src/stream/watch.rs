//! Watching someone's stream: the viewer's side of a Go Live connection. Discord is asked to
//! watch (STREAM_WATCH), answers with the stream's server like for the person's own stream, and
//! the viewer connects there: the same signalling and DAVE group as the streamer's side, but the
//! video comes in (`incoming`).

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow};
use serde_json::{Value, json};
use tokio::net::UdpSocket;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use crate::discord::model::Id;
use crate::stream::connection::{Dave, Incoming, Socket, Target, discover, id_of, op, uuid};
use crate::stream::Preview;
use crate::stream::incoming::IncomingVideo;
use crate::stream::receive;
use crate::stream::rtp::{self, Cipher, Packetizer};

/// How watching goes, for the app.
#[derive(Clone, Debug, PartialEq)]
pub enum WatchEvent {
    /// Connected; pictures follow once a keyframe arrives.
    Connected,
    /// The first picture: its size.
    Showing { width: u32, height: u32 },
    /// Watching stopped; `Some` says why when it was not the person's choice.
    Ended(Option<String>),
}

/// Connects to the stream as a viewer and hands its frames to a decoder thread until `stop`.
pub async fn run(
    target: Target,
    streamer: Id,
    preview: Arc<Preview>,
    stop: Arc<tokio::sync::Notify>,
    report: impl Fn(WatchEvent) + Send + Sync + 'static,
    sound: impl Fn(Vec<f32>) + Send,
) -> anyhow::Result<()> {
    let report = Arc::new(report);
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
    let own_ssrc = ready["ssrc"].as_u64().ok_or_else(|| anyhow!("no ssrc in READY"))? as u32;
    let ip: std::net::IpAddr = ready["ip"].as_str().unwrap_or_default().parse().context("READY ip")?;
    let port = ready["port"].as_u64().unwrap_or(0) as u16;
    let offered: Vec<&str> = ready["modes"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let mode = *Cipher::MODES.iter().find(|m| offered.contains(m)).ok_or_else(|| anyhow!("no common encryption mode in {offered:?}"))?;

    let udp = UdpSocket::bind("0.0.0.0:0").await?;
    udp.connect((ip, port)).await?;
    let (address, external_port) = discover(&udp, own_ssrc).await?;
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
                        "encode": false, "decode": true,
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
    // Only for the RTCP this side sends (keyframe requests and receiver reports).
    let mut rtcp = Packetizer::new(own_ssrc, Cipher::new(chosen, &key)?);
    let version = description["dave_protocol_version"].as_u64().unwrap_or(0) as u16;
    crate::cache::debug_log(&format!(
        "watch: connected to {endpoint}; ssrc {own_ssrc}; {chosen}; DAVE version {version}; video codec {}",
        description["video_codec"].as_str().unwrap_or("?"),
    ));
    let group = target.server_id.parse::<u64>().context("rtc_server_id")?.saturating_sub(1);
    let mut dave = Dave::start(&mut socket, version, target.me.0, group).await?;
    // The streamer is in the group, so the key package covers them.
    dave.users.insert(streamer.0);
    let mut streamer_ssrc = None;
    for message in early {
        note_streamer(&message, streamer, &mut streamer_ssrc);
        dave.handle(&mut socket, message).await?;
    }
    // Nothing goes out from this side; the video wanted is the streamer's, at full quality.
    socket.send(op::VIDEO, json!({ "audio_ssrc": own_ssrc, "video_ssrc": 0, "rtx_ssrc": 0, "streams": [] })).await?;
    socket.send(op::MEDIA_SINK_WANTS, sink_wants(streamer_ssrc)).await?;
    report(WatchEvent::Connected);

    let mut video = {
        let report = report.clone();
        IncomingVideo::start(preview, move |width, height| report(WatchEvent::Showing { width, height }))?
    };

    let mut heartbeat = tokio::time::interval(Duration::from_millis(interval.max(1000.0) as u64));
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut reports = tokio::time::interval(Duration::from_secs(1));
    reports.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut unreadable = 0u64;
    let mut logged = Instant::now();
    // The stream's sound: Opus at 48 kHz stereo, played in the order it was sent.
    let mut opus = opus2::Decoder::new(crate::audio::RATE, opus2::Channels::Stereo).context("Opus decoder")?;
    let mut pcm = vec![0f32; 5760 * 2];
    let mut last_sound: Option<u16> = None;
    let mut datagram = vec![0u8; 2048];
    loop {
        if let Some(media) = streamer_ssrc
            && video.keyframe_due()
        {
            udp.send(&rtcp.rtcp(receive::picture_loss(own_ssrc, media))?).await?;
        }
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
                if let Some(message) = message? {
                    if note_streamer(&message, streamer, &mut streamer_ssrc) {
                        socket.send(op::MEDIA_SINK_WANTS, sink_wants(streamer_ssrc)).await?;
                    }
                    if dave.handle(&mut socket, message).await? {
                        video.need_keyframe();
                    }
                }
            }
            _ = reports.tick() => {
                if let Some(error) = video.failure() {
                    anyhow::bail!(error);
                }
                if let Some(media) = streamer_ssrc
                    && let Some(report) = video.report(own_ssrc, media)
                {
                    udp.send(&rtcp.rtcp(report)?).await?;
                }
                if logged.elapsed() >= Duration::from_secs(30) {
                    logged = Instant::now();
                    crate::cache::debug_log(&format!("watch: {} unreadable={unreadable}", video.summary()));
                }
            }
            received = udp.recv(&mut datagram) => {
                let length = received?;
                let packet = &datagram[..length];
                if receive::is_rtcp(packet) {
                    continue;
                }
                let Some(plain) = receive::clear_len(packet).and_then(|clear| cipher.open(packet, clear)) else {
                    unreadable += 1;
                    continue;
                };
                let Some(rtp_packet) = receive::parse(&plain) else { continue };
                if rtp_packet.payload_type == rtp::OPUS_PAYLOAD_TYPE {
                    // Late sound is dropped: it would play out of order.
                    let fresh = last_sound.is_none_or(|last| rtp_packet.sequence.wrapping_sub(last) as i16 > 0);
                    if fresh && let Some(frame) = dave.decrypt(streamer.0, davey::MediaType::AUDIO, rtp_packet.payload) {
                        last_sound = Some(rtp_packet.sequence);
                        if let Ok(samples) = opus.decode_float(&frame, &mut pcm, false) {
                            sound(pcm[..samples * 2].to_vec());
                        }
                    }
                    continue;
                }
                if rtp_packet.payload_type != rtp::H264_PAYLOAD_TYPE {
                    // Retransmissions, which this side never asks for.
                    continue;
                }
                streamer_ssrc.get_or_insert(rtp_packet.ssrc);
                video.push(&rtp_packet, |frame| dave.decrypt(streamer.0, davey::MediaType::VIDEO, frame))?;
            }
        }
    }
}

/// Learns the streamer's video SSRC from the server's VIDEO message about them; true when it
/// is new.
fn note_streamer(message: &Incoming, streamer: Id, ssrc: &mut Option<u32>) -> bool {
    if let Incoming::Json(op::VIDEO, d) = message
        && id_of(&d["user_id"]) == Some(streamer.0)
    {
        let video = d["streams"].as_array().and_then(|s| s.first()).and_then(|s| s["ssrc"].as_u64()).or_else(|| d["video_ssrc"].as_u64());
        if let Some(video) = video.filter(|v| *v != 0).map(|v| v as u32)
            && *ssrc != Some(video)
        {
            *ssrc = Some(video);
            return true;
        }
    }
    false
}

/// MEDIA_SINK_WANTS: every stream at full quality (0 to 100), the streamer's by name once known.
fn sink_wants(streamer_ssrc: Option<u32>) -> Value {
    let mut wants = json!({ "any": 100 });
    if let Some(ssrc) = streamer_ssrc {
        wants[ssrc.to_string()] = json!(100);
    }
    wants
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::discord::model::Id;
    use crate::stream::connection::{Incoming, op};
    use crate::stream::watch::*;

    #[test]
    fn the_streamers_video_is_asked_for_by_its_ssrc() {
        assert_eq!(sink_wants(None), json!({ "any": 100 }));
        let mut ssrc = None;
        let about = |user: &str| Incoming::Json(op::VIDEO, json!({ "user_id": user, "audio_ssrc": 10, "video_ssrc": 11, "streams": [{ "ssrc": 11, "rtx_ssrc": 12 }] }));
        // Someone else's video is not the stream's.
        assert!(!note_streamer(&about("5"), Id(9), &mut ssrc));
        assert!(note_streamer(&about("9"), Id(9), &mut ssrc));
        assert!(!note_streamer(&about("9"), Id(9), &mut ssrc));
        assert_eq!(sink_wants(ssrc), json!({ "any": 100, "11": 100 }));
    }
}
