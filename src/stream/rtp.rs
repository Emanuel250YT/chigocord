//! RTP for the stream's video: H.264 access units cut into packets (RFC 6184: single NAL unit
//! packets, FU-A fragments for the big ones) and Discord's transport encryption, the `_rtpsize`
//! AEAD modes, where the RTP header up to the extension header is authenticated but not encrypted.
//! Also the RTCP the stream needs: sender reports out, keyframe requests and receiver reports in.
//!
//! DAVE encrypts a whole access unit before it is cut into packets, and a viewer checks it after
//! putting the packets back together with a 4-byte start code before each unit. So the frame is
//! first brought to exactly that form (`prepare`), and after encryption the packets are cut at
//! the unit boundaries known from the plain frame: never by searching the ciphertext.

use std::collections::VecDeque;
use std::ops::Range;
use std::time::{Duration, Instant};

use aes_gcm::Aes256Gcm;
use aes_gcm::aead::{AeadInPlace, KeyInit};
use anyhow::anyhow;
use chacha20poly1305::XChaCha20Poly1305;

pub const OPUS_PAYLOAD_TYPE: u8 = 120;
pub const H264_PAYLOAD_TYPE: u8 = 101;
pub const H264_RTX_PAYLOAD_TYPE: u8 = 102;
/// H.264 bytes per packet; with headers, tag and nonce a packet stays under 1300 bytes.
const MAX_NAL_BYTES: usize = 1200;
/// 90 kHz, the RTP clock of every video codec.
pub const VIDEO_CLOCK: u64 = 90_000;

const NAL_FU_A: u8 = 28;
pub const NAL_IDR: u8 = 5;
pub const NAL_SPS: u8 = 7;
pub const NAL_PPS: u8 = 8;
/// Access unit delimiters carry nothing a viewer needs.
const NAL_AUD: u8 = 9;

const RTCP_SENDER_REPORT: u8 = 200;
const RTCP_RECEIVER_REPORT: u8 = 201;
/// Transport feedback: FMT 1 lists lost packets to send again.
const RTCP_RTPFB: u8 = 205;
/// Payload-specific feedback: FMT 1 is a picture loss indication, FMT 4 a full intra request.
const RTCP_PSFB: u8 = 206;

pub fn nal_type(nal: &[u8]) -> u8 {
    nal.first().map_or(0, |b| b & 0x1f)
}

/// The NAL units of an Annex B stream, without their start codes.
pub fn nal_units(stream: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= stream.len() {
        if stream[i] == 0 && stream[i + 1] == 0 && stream[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut units = Vec::with_capacity(starts.len());
    for (n, &start) in starts.iter().enumerate() {
        let mut end = starts.get(n + 1).map_or(stream.len(), |next| next - 3);
        // A four-byte start code leaves its first zero at the end of the previous unit.
        while n + 1 < starts.len() && end > start && stream[end - 1] == 0 {
            end -= 1;
        }
        if end > start {
            units.push(&stream[start..end]);
        }
    }
    units
}

/// Joins NAL units back into Annex B.
pub fn annex_b<'a>(units: impl IntoIterator<Item = &'a [u8]>) -> Vec<u8> {
    let mut out = Vec::new();
    for unit in units {
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(unit);
    }
    out
}

/// One access unit in the form a viewer rebuilds: every unit behind a 4-byte start code, without
/// access unit delimiters. Returns the frame and where each unit's bytes are in it.
pub fn prepare(access_unit: &[u8]) -> (Vec<u8>, Vec<Range<usize>>) {
    let mut frame = Vec::with_capacity(access_unit.len() + 8);
    let mut spans = Vec::new();
    for unit in nal_units(access_unit).into_iter().filter(|u| nal_type(u) != NAL_AUD) {
        frame.extend_from_slice(&[0, 0, 0, 1]);
        spans.push(frame.len()..frame.len() + unit.len());
        frame.extend_from_slice(unit);
    }
    (frame, spans)
}

/// The units of a prepared frame after DAVE: encryption keeps every unit in place and appends its
/// trailer at the end, which travels with the last unit.
pub fn units<'a>(frame: &'a [u8], spans: &[Range<usize>]) -> Vec<&'a [u8]> {
    let last = spans.len().saturating_sub(1);
    spans
        .iter()
        .enumerate()
        .filter_map(|(i, span)| frame.get(span.start..if i == last { frame.len() } else { span.end }))
        .collect()
}

/// The RTP payloads for one access unit, in order; the last one ends the frame (marker bit).
pub fn payloads(units: &[&[u8]]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for unit in units.iter().filter(|u| !u.is_empty()) {
        if unit.len() <= MAX_NAL_BYTES {
            out.push(unit.to_vec());
            continue;
        }
        let header = unit[0];
        let indicator = (header & 0xe0) | NAL_FU_A;
        let body = &unit[1..];
        let pieces = body.chunks(MAX_NAL_BYTES - 2).collect::<Vec<_>>();
        for (i, piece) in pieces.iter().enumerate() {
            let mut fu_header = header & 0x1f;
            if i == 0 {
                fu_header |= 0x80;
            }
            if i == pieces.len() - 1 {
                fu_header |= 0x40;
            }
            let mut payload = Vec::with_capacity(piece.len() + 2);
            payload.extend_from_slice(&[indicator, fu_header]);
            payload.extend_from_slice(piece);
            out.push(payload);
        }
    }
    out
}

/// The negotiated transport encryption.
pub enum Cipher {
    Aes(Box<Aes256Gcm>),
    XChaCha(Box<XChaCha20Poly1305>),
}

impl Cipher {
    /// Modes in order of preference, as Discord names them.
    pub const MODES: [&str; 2] = ["aead_aes256_gcm_rtpsize", "aead_xchacha20_poly1305_rtpsize"];

    /// Decrypts a packet from the server: the first `clear` bytes are authenticated only, then the
    /// ciphertext, its 16-byte tag and the 4-byte nonce counter. Returns the whole plain packet.
    pub fn open(&self, packet: &[u8], clear: usize) -> Option<Vec<u8>> {
        if packet.len() < clear + 16 + 4 {
            return None;
        }
        let (rest, counter) = packet.split_at(packet.len() - 4);
        let (sealed, tag) = rest.split_at(rest.len() - 16);
        let (header, body) = sealed.split_at(clear);
        let mut plain = body.to_vec();
        match self {
            Cipher::Aes(cipher) => {
                let mut nonce = aes_gcm::Nonce::default();
                nonce[..4].copy_from_slice(counter);
                cipher.decrypt_in_place_detached(&nonce, header, &mut plain, tag.into()).ok()?;
            }
            Cipher::XChaCha(cipher) => {
                let mut nonce = chacha20poly1305::XNonce::default();
                nonce[..4].copy_from_slice(counter);
                cipher.decrypt_in_place_detached(&nonce, header, &mut plain, tag.into()).ok()?;
            }
        }
        let mut out = header.to_vec();
        out.extend(plain);
        Some(out)
    }

    pub fn new(mode: &str, key: &[u8]) -> anyhow::Result<Self> {
        match mode {
            "aead_aes256_gcm_rtpsize" => Ok(Self::Aes(Box::new(Aes256Gcm::new_from_slice(key).map_err(|_| anyhow!("bad key"))?))),
            "aead_xchacha20_poly1305_rtpsize" => {
                Ok(Self::XChaCha(Box::new(XChaCha20Poly1305::new_from_slice(key).map_err(|_| anyhow!("bad key"))?)))
            }
            other => Err(anyhow!("unsupported encryption mode {other}")),
        }
    }
}

/// Fixed header (12 bytes) plus the one-word extension header that `_rtpsize` authenticates.
const HEADER: usize = 16;

/// Extension id 6, three bytes: minimum delay 0, maximum 10 (×10 ms).
const PLAYOUT_DELAY: [u8; 4] = [0x62, 0x00, 0x00, 0x0a];

/// What the server said over RTCP.
#[derive(Debug, Default, PartialEq)]
pub struct Feedback {
    /// A viewer needs a keyframe (picture loss or full intra request).
    pub keyframe: bool,
    /// Receiver reports about `ssrc`: (fraction lost of 256, packets lost, highest sequence).
    pub received: Option<(u8, u32, u32)>,
    /// Sequence numbers of `ssrc`'s packets that got lost (RFC 4585 generic NACK).
    pub lost: Vec<u16>,
}

/// Reads a decrypted compound RTCP packet for what matters to a sender.
pub fn feedback(packet: &[u8], ssrc: u32) -> Feedback {
    let mut out = Feedback::default();
    let mut at = 0;
    while at + 8 <= packet.len() {
        let (first, kind) = (packet[at], packet[at + 1]);
        let length = (usize::from(u16::from_be_bytes([packet[at + 2], packet[at + 3]])) + 1) * 4;
        let part = &packet[at..(at + length).min(packet.len())];
        match kind {
            RTCP_PSFB if matches!(first & 0x1f, 1 | 4) => out.keyframe = true,
            RTCP_RTPFB if first & 0x1f == 1 && part.get(8..12) == Some(&ssrc.to_be_bytes()[..]) => {
                // Each entry: a sequence number, and a bit for each of the sixteen after it.
                for entry in part[12..].chunks_exact(4) {
                    let base = u16::from_be_bytes([entry[0], entry[1]]);
                    let after = u16::from_be_bytes([entry[2], entry[3]]);
                    out.lost.push(base);
                    out.lost.extend((0..16).filter(|bit| after & (1 << bit) != 0).map(|bit| base.wrapping_add(bit + 1)));
                }
            }
            RTCP_RECEIVER_REPORT | RTCP_SENDER_REPORT => {
                let blocks = usize::from(first & 0x1f);
                let start = if kind == RTCP_SENDER_REPORT { 28 } else { 8 };
                for block in part.get(start..).unwrap_or_default().chunks_exact(24).take(blocks) {
                    if u32::from_be_bytes([block[0], block[1], block[2], block[3]]) == ssrc {
                        let lost = u32::from_be_bytes([0, block[5], block[6], block[7]]);
                        let highest = u32::from_be_bytes([block[8], block[9], block[10], block[11]]);
                        out.received = Some((block[4], lost, highest));
                    }
                }
            }
            _ => {}
        }
        at += length;
    }
    out
}

/// Sent packets kept to send again when they get lost: a second or two of a stream.
const KEPT: usize = 768;
/// A packet is not sent again sooner than this: the last copy may still be on its way.
const RESEND_GAP: Duration = Duration::from_millis(40);

/// A sent packet, before encryption.
struct Sent {
    sequence: u16,
    timestamp: u32,
    marker: bool,
    payload: Vec<u8>,
    resent: Option<Instant>,
}

/// Builds and encrypts the RTP packets of one stream: its SSRC and the one lost packets are
/// sent again on (RFC 4588).
pub struct Packetizer {
    ssrc: u32,
    rtx: Option<(u32, u16)>,
    sent: VecDeque<Sent>,
    sequence: u16,
    nonce: u32,
    cipher: Cipher,
    /// For sender reports: packets and payload bytes sent, and the last frame's time.
    pub sent_packets: u32,
    pub sent_bytes: u32,
    last_timestamp: Option<(u32, std::time::SystemTime)>,
}

impl Packetizer {
    pub fn new(ssrc: u32, cipher: Cipher) -> Self {
        Self { ssrc, rtx: None, sent: VecDeque::new(), sequence: rand::random(), nonce: 0, cipher, sent_packets: 0, sent_bytes: 0, last_timestamp: None }
    }

    /// Keeps what is sent, to send it again on `ssrc` when it gets lost.
    pub fn resend_on(&mut self, ssrc: u32) {
        self.rtx = Some((ssrc, rand::random()));
    }

    pub fn cipher(&self) -> &Cipher {
        &self.cipher
    }

    /// A lost packet again: the same frame's time, on the retransmission SSRC with its own
    /// count, the lost sequence number ahead of the payload. `None` when it is too old, or was
    /// just sent again.
    pub fn resend(&mut self, lost: u16) -> Option<anyhow::Result<Vec<u8>>> {
        let (ssrc, sequence) = self.rtx.as_mut()?;
        let sent = self.sent.iter_mut().find(|sent| sent.sequence == lost)?;
        if sent.resent.is_some_and(|at| at.elapsed() < RESEND_GAP) {
            return None;
        }
        sent.resent = Some(Instant::now());
        let mut packet = header(H264_RTX_PAYLOAD_TYPE, sent.marker, *sequence, sent.timestamp, *ssrc, sent.payload.len() + 2);
        packet.extend_from_slice(&lost.to_be_bytes());
        packet.extend_from_slice(&sent.payload);
        *sequence = sequence.wrapping_add(1);
        Some(self.seal(packet, HEADER))
    }

    /// The encrypted packets for one frame at `timestamp` (90 kHz): a frame from `prepare`
    /// (DAVE-encrypted or not) and its unit spans.
    pub fn packets(&mut self, frame: &[u8], spans: &[Range<usize>], timestamp: u32) -> anyhow::Result<Vec<Vec<u8>>> {
        let payloads = payloads(&units(frame, spans));
        let last = payloads.len().saturating_sub(1);
        let packets = payloads.iter().enumerate().map(|(i, payload)| self.packet(payload, timestamp, i == last)).collect();
        self.last_timestamp = Some((timestamp, std::time::SystemTime::now()));
        packets
    }

    /// An RTCP sender report (RFC 3550 6.4.1): the wall clock against the RTP clock, and what was
    /// sent. The 8-byte header is authenticated, the sender info encrypted.
    pub fn sender_report(&mut self) -> anyhow::Result<Option<Vec<u8>>> {
        let Some((timestamp, at)) = self.last_timestamp else { return Ok(None) };
        let now = std::time::SystemTime::now();
        let since = now.duration_since(at).unwrap_or_default();
        let rtp_now = timestamp.wrapping_add((since.as_secs_f64() * VIDEO_CLOCK as f64) as u32);
        // NTP counts from 1900.
        let unix = now.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        let seconds = (unix.as_secs() + 2_208_988_800) as u32;
        let fraction = ((u64::from(unix.subsec_nanos()) << 32) / 1_000_000_000) as u32;
        let mut packet = vec![0x80, RTCP_SENDER_REPORT, 0x00, 0x06];
        packet.extend_from_slice(&self.ssrc.to_be_bytes());
        for word in [seconds, fraction, rtp_now, self.sent_packets, self.sent_bytes] {
            packet.extend_from_slice(&word.to_be_bytes());
        }
        self.seal(packet, 8).map(Some)
    }

    fn packet(&mut self, payload: &[u8], timestamp: u32, marker: bool) -> anyhow::Result<Vec<u8>> {
        let mut packet = header(H264_PAYLOAD_TYPE, marker, self.sequence, timestamp, self.ssrc, payload.len());
        packet.extend_from_slice(payload);
        if self.rtx.is_some() {
            if self.sent.len() == KEPT {
                self.sent.pop_front();
            }
            self.sent.push_back(Sent { sequence: self.sequence, timestamp, marker, payload: payload.to_vec(), resent: None });
        }
        self.sequence = self.sequence.wrapping_add(1);
        self.sent_packets = self.sent_packets.wrapping_add(1);
        self.sent_bytes = self.sent_bytes.wrapping_add(payload.len() as u32);
        self.seal(packet, HEADER)
    }

    /// An RTCP packet sealed for the server: its 8-byte header authenticated, the rest encrypted.
    pub fn rtcp(&mut self, packet: Vec<u8>) -> anyhow::Result<Vec<u8>> {
        self.seal(packet, 8)
    }

    /// Encrypts everything after the first `clear` bytes in place and appends the tag and the
    /// 4-byte nonce counter.
    fn seal(&mut self, mut packet: Vec<u8>, clear: usize) -> anyhow::Result<Vec<u8>> {
        let counter = self.nonce;
        self.nonce = self.nonce.wrapping_add(1);
        let (header, body) = packet.split_at_mut(clear);
        let tag = match &self.cipher {
            Cipher::Aes(cipher) => {
                let mut nonce = aes_gcm::Nonce::default();
                nonce[..4].copy_from_slice(&counter.to_be_bytes());
                cipher.encrypt_in_place_detached(&nonce, header, body).map_err(|_| anyhow!("encryption failed"))?.to_vec()
            }
            Cipher::XChaCha(cipher) => {
                let mut nonce = chacha20poly1305::XNonce::default();
                nonce[..4].copy_from_slice(&counter.to_be_bytes());
                cipher.encrypt_in_place_detached(&nonce, header, body).map_err(|_| anyhow!("encryption failed"))?.to_vec()
            }
        };
        packet.extend_from_slice(&tag);
        packet.extend_from_slice(&counter.to_be_bytes());
        Ok(packet)
    }
}

/// A packet's headers, with room for `payload` bytes and what encryption adds.
fn header(payload_type: u8, marker: bool, sequence: u16, timestamp: u32, ssrc: u32, payload: usize) -> Vec<u8> {
    let mut packet = Vec::with_capacity(HEADER + 4 + payload + 16 + 4);
    // Version 2, extension present; marker ends the frame.
    packet.push(0x90);
    packet.push(((marker as u8) << 7) | payload_type);
    packet.extend_from_slice(&sequence.to_be_bytes());
    packet.extend_from_slice(&timestamp.to_be_bytes());
    packet.extend_from_slice(&ssrc.to_be_bytes());
    // One-byte header extensions (0xBEDE), one word: playout delay (id 6, Discord's id for it
    // on its UDP protocol) of 0 to 100 ms, so viewers show frames as soon as they arrive.
    packet.extend_from_slice(&[0xbe, 0xde, 0x00, 0x01]);
    packet.extend_from_slice(&PLAYOUT_DELAY);
    packet
}

#[cfg(test)]
mod tests {
    use aes_gcm::Aes256Gcm;
    use aes_gcm::aead::{AeadInPlace, KeyInit};

    use crate::stream::rtp::*;

    #[test]
    fn splits_annex_b_with_both_start_code_sizes() {
        let stream = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 4, 5];
        let units = nal_units(&stream);
        assert_eq!(units, vec![&[0x67, 1, 2][..], &[0x68, 3][..], &[0x65, 4, 5][..]]);
        assert_eq!(nal_units(&annex_b(units.clone())), units);
    }

    #[test]
    fn big_units_become_fu_a_fragments() {
        let mut idr = vec![0x65];
        idr.extend((0..3000u32).map(|i| (i % 251) as u8 + 1));
        let small = [0x67u8, 9, 9];
        let out = payloads(&[&small, &idr]);
        assert_eq!(out[0], small);
        let fragments = &out[1..];
        assert_eq!(fragments.len(), 3);
        assert!(fragments.iter().all(|f| f[0] == (0x60 | 28) && f.len() <= 1200));
        assert_eq!(fragments[0][1], 0x80 | 5);
        assert_eq!(fragments[1][1], 5);
        assert_eq!(fragments[2][1], 0x40 | 5);
        let rebuilt: Vec<u8> = std::iter::once(0x65).chain(fragments.iter().flat_map(|f| f[2..].iter().copied())).collect();
        assert_eq!(rebuilt, idr);
    }

    #[test]
    fn packets_authenticate_the_header_and_end_frames_with_the_marker() {
        let key = [7u8; 32];
        let mut packetizer = Packetizer::new(0x0102_0304, Cipher::new("aead_aes256_gcm_rtpsize", &key).unwrap());
        let mut frame = vec![0, 0, 0, 1, 0x65];
        frame.extend(std::iter::repeat_n(0xab, 2000));
        let (frame, spans) = prepare(&frame);
        let packets = packetizer.packets(&frame, &spans, 9000).unwrap();
        assert_eq!(packets.len(), 2);
        for (i, packet) in packets.iter().enumerate() {
            assert_eq!(packet[0], 0x90);
            assert_eq!(packet[1] & 0x7f, H264_PAYLOAD_TYPE);
            assert_eq!(packet[1] >> 7, (i == 1) as u8);
            assert_eq!(&packet[4..8], &9000u32.to_be_bytes());
            assert_eq!(&packet[8..12], &[1, 2, 3, 4]);
            assert_eq!(&packet[12..16], &[0xbe, 0xde, 0, 1]);
            // What a voice server does: the trailing counter rebuilds the nonce.
            let (rest, counter) = packet.split_at(packet.len() - 4);
            let (sealed, tag) = rest.split_at(rest.len() - 16);
            let mut nonce = aes_gcm::Nonce::default();
            nonce[..4].copy_from_slice(counter);
            let mut body = sealed[16..].to_vec();
            Aes256Gcm::new_from_slice(&key)
                .unwrap()
                .decrypt_in_place_detached(&nonce, &sealed[..16], &mut body, tag.into())
                .expect("authentic");
            assert_eq!(&body[..4], &PLAYOUT_DELAY);
            assert_eq!(body[4], 0x7c);
        }
        let first_sequence = u16::from_be_bytes([packets[0][2], packets[0][3]]);
        assert_eq!(u16::from_be_bytes([packets[1][2], packets[1][3]]), first_sequence.wrapping_add(1));
    }

    /// What a viewer's depacketizer does: a 4-byte start code before every unit, FU-A fragments
    /// joined back.
    fn rebuild(payloads: &[Vec<u8>]) -> Vec<u8> {
        let mut frame = Vec::new();
        for payload in payloads {
            if payload[0] & 0x1f == 28 {
                if payload[1] & 0x80 != 0 {
                    frame.extend_from_slice(&[0, 0, 0, 1, (payload[0] & 0xe0) | (payload[1] & 0x1f)]);
                }
                frame.extend_from_slice(&payload[2..]);
            } else {
                frame.extend_from_slice(&[0, 0, 0, 1]);
                frame.extend_from_slice(payload);
            }
        }
        frame
    }

    #[test]
    fn viewers_rebuild_the_exact_frame_that_was_encrypted() {
        // The encoder's form: an access unit delimiter, 3- and 4-byte start codes.
        let mut encoded = vec![0, 0, 0, 1, 0x09, 0xf0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x68, 3, 0, 0, 1, 0x65];
        encoded.extend((0..3000u32).map(|i| (i % 250) as u8 + 2));
        let (mut frame, spans) = prepare(&encoded);
        assert_eq!(&frame[..10], &[0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0], "delimiter gone, long start codes");
        assert_eq!(spans.len(), 3);
        // DAVE keeps every unit where it was and appends a trailer, which may hold anything,
        // start codes and zeros included.
        frame.extend_from_slice(&[0, 0, 1, 0, 0, 0, 1, 0, 0xfa, 0xfa]);
        let payloads = payloads(&units(&frame, &spans));
        assert_eq!(rebuild(&payloads), frame);
    }

    #[test]
    fn lost_packets_are_named_and_sent_again() {
        // Sequence 65535 lost, and the first and third after it; then a report about another SSRC.
        let mut report = vec![0x81, 205, 0, 3, 0, 0, 0, 1, 0, 0, 0, 9, 0xff, 0xff, 0, 0b101];
        report.extend([0x81, 205, 0, 3, 0, 0, 0, 1, 0, 0, 0, 8, 0, 7, 0, 0]);
        assert_eq!(feedback(&report, 9).lost, vec![65535, 0, 2]);

        let key = [7u8; 32];
        let mut packetizer = Packetizer::new(9, Cipher::new("aead_aes256_gcm_rtpsize", &key).unwrap());
        packetizer.resend_on(10);
        let (frame, spans) = prepare(&[0, 0, 0, 1, 0x65, 1, 2, 3]);
        let first = packetizer.packets(&frame, &spans, 9000).unwrap().remove(0);
        let sequence = u16::from_be_bytes([first[2], first[3]]);
        let again = packetizer.resend(sequence).expect("kept").unwrap();
        assert_eq!(again[1], 0x80 | H264_RTX_PAYLOAD_TYPE);
        assert_eq!(&again[4..8], &9000u32.to_be_bytes());
        assert_eq!(&again[8..12], &10u32.to_be_bytes());
        let plain = packetizer.cipher().open(&again, HEADER).expect("authentic");
        assert_eq!(&plain[HEADER + 4..], [&sequence.to_be_bytes()[..], &[0x65, 1, 2, 3]].concat());
        assert!(packetizer.resend(sequence).is_none(), "not twice in a row");
        assert!(packetizer.resend(sequence.wrapping_add(1)).is_none(), "never sent");
    }

    #[test]
    fn sender_reports_open_with_the_header_in_the_clear() {
        let key = [3u8; 32];
        let mut packetizer = Packetizer::new(77, Cipher::new("aead_aes256_gcm_rtpsize", &key).unwrap());
        assert!(packetizer.sender_report().unwrap().is_none(), "nothing sent yet");
        let (frame, spans) = prepare(&[0, 0, 0, 1, 0x65, 1, 2, 3]);
        packetizer.packets(&frame, &spans, 1000).unwrap();
        let report = packetizer.sender_report().unwrap().expect("a report");
        let plain = Cipher::new("aead_aes256_gcm_rtpsize", &key).unwrap().open(&report, 8).expect("authentic");
        assert_eq!(&plain[..8], &[0x80, 200, 0, 6, 0, 0, 0, 77]);
        assert_eq!(plain.len(), 28);
        assert_eq!(u32::from_be_bytes(plain[20..24].try_into().unwrap()), 1, "one packet sent");
    }

    #[test]
    fn reads_keyframe_requests_and_receiver_reports() {
        let mut report = vec![0x81, 201, 0, 7, 0, 0, 0, 9];
        report.extend_from_slice(&5u32.to_be_bytes());
        report.extend_from_slice(&[12, 0, 0, 3, 0, 0, 0x10, 0x20]);
        report.extend_from_slice(&[0; 12]);
        let pli = [0x81, 206, 0, 2, 0, 0, 0, 9, 0, 0, 0, 5];
        let mut compound = report.clone();
        compound.extend_from_slice(&pli);
        assert_eq!(feedback(&compound, 5), Feedback { keyframe: true, received: Some((12, 3, 0x1020)), lost: Vec::new() });
        assert_eq!(feedback(&report, 6), Feedback::default(), "a report about someone else");
    }
}
