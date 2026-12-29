//! Receiving video (not in upstream songbird, see `CHANGES.md`).
//!
//! The driver only asks Discord for others' video and hands everything about it to a
//! [`VideoSink`] as it comes: the signalling, and the packets still in their transport
//! encryption. The sound of the call goes on as in upstream.

use super::{crypto::CryptoMode, tasks::message::WsMessage};
use flume::WeakSender;
use serde_json::{json, Value};
use std::{
    net::UdpSocket,
    sync::{
        atomic::{AtomicU16, Ordering},
        Arc,
        RwLock,
    },
};

/// Voice gateway: who sends video, and on which SSRCs.
pub const VIDEO: u8 = 12;
/// Voice gateway: which of that video this side wants, and how good.
pub const MEDIA_SINK_WANTS: u8 = 15;

const OPUS_PAYLOAD_TYPE: u8 = 120;
pub(crate) const H264_PAYLOAD_TYPE: u8 = 101;
pub(crate) const H264_RTX_PAYLOAD_TYPE: u8 = 102;

/// Takes the video side of a voice connection. Its functions are called from the driver's own
/// tasks and have to return at once.
pub trait VideoSink: Send + Sync {
    /// A new connection starts: whatever the last one said is over.
    fn connecting(&self);
    /// Connected; `signal` may already have come.
    fn connected(&self, link: VideoLink);
    /// Someone's video started, changed or stopped: the data of a [`VIDEO`] message.
    fn signal(&self, data: Value);
    /// An RTP packet that is not the call's sound, or an RTCP one, as it came from the server.
    fn packet(&self, packet: &[u8]);
}

/// What a [`VideoSink`] needs to read and answer what it gets.
pub struct VideoLink {
    /// This side's SSRC.
    pub ssrc: u32,
    /// The transport encryption.
    pub mode: CryptoMode,
    /// Its key.
    pub key: Vec<u8>,
    pub(crate) udp: UdpSocket,
    /// Weak: the driver's websocket task ends once nobody can send to it.
    pub(crate) ws: WeakSender<WsMessage>,
    pub(crate) dave_session: Arc<RwLock<Option<davey::DaveSession>>>,
    pub(crate) dave_protocol_version: Arc<AtomicU16>,
}

impl VideoLink {
    /// Sends a packet that is already encrypted. The driver counts its nonces from the upper
    /// half of their range up, so whoever encrypts has to stay in the lower one.
    pub fn send(&self, packet: &[u8]) -> std::io::Result<()> {
        self.udp.send(packet).map(|_| ())
    }

    /// Says which video is wanted: the data of a [`MEDIA_SINK_WANTS`] message.
    pub fn want(&self, wants: &Value) {
        if let Some(ws) = self.ws.upgrade() {
            let message = json!({ "op": MEDIA_SINK_WANTS, "d": wants }).to_string();
            let _ = ws.send(WsMessage::Text(message));
        }
    }

    /// A whole video frame of `user` as it was before end-to-end encryption. `None` while there
    /// is no key for them, or when it does not open.
    pub fn decrypt(&self, user: u64, frame: &[u8]) -> Option<Vec<u8>> {
        if self.dave_protocol_version.load(Ordering::Relaxed) == 0 {
            return Some(frame.to_vec());
        }
        let mut session = self.dave_session.write().ok()?;
        session
            .as_mut()?
            .decrypt(user, davey::MediaType::VIDEO, frame)
            .ok()
    }
}

/// `packet` is for the [`VideoSink`]: RTP or RTCP, but not the call's sound.
pub(crate) fn is_video(packet: &[u8]) -> bool {
    packet.len() >= 8
        && packet[0] >> 6 == 2
        && packet[1] & 0x7f != OPUS_PAYLOAD_TYPE
}

/// What the client says in IDENTIFY to be sent others' video.
pub(crate) fn add_to_identify(message: &mut Value) {
    message["d"]["video"] = json!(true);
    message["d"]["streams"] = json!([{ "type": "video", "rid": "100", "quality": 100 }]);
}

/// The codecs of SELECT_PROTOCOL: H.264 is read, none is sent.
pub(crate) fn add_to_select_protocol(message: &mut Value) {
    message["d"]["codecs"] = json!([
        {
            "name": "opus", "type": "audio", "priority": 1000,
            "payload_type": OPUS_PAYLOAD_TYPE,
        },
        {
            "name": "H264", "type": "video", "priority": 1000,
            "payload_type": H264_PAYLOAD_TYPE, "rtx_payload_type": H264_RTX_PAYLOAD_TYPE,
            "encode": false, "decode": true,
        },
    ]);
    message["d"]["rtc_connection_id"] = json!(uuid::Uuid::new_v4().to_string());
}
