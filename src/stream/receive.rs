//! The receiving side of a stream: RTP packets from the server put back into H.264 access units
//! (RFC 6184: single NAL unit packets, STAP-A aggregates and FU-A fragments), each unit behind a
//! 4-byte start code, the form DAVE checks a frame in; and the RTCP a viewer sends back.

use std::time::{Duration, Instant};

use crate::stream::rtp::{NAL_IDR, NAL_SPS, nal_type, nal_units};

const NAL_STAP_A: u8 = 24;
const NAL_FU_A: u8 = 28;
const RTCP_RECEIVER_REPORT: u8 = 201;
const RTCP_PSFB: u8 = 206;
/// Frames collected at once; more means packets of old ones were lost.
const MOST_PENDING: usize = 6;
/// A frame not complete after this long never will be: its missing packets were lost.
const FRAME_TIMEOUT: Duration = Duration::from_millis(150);

/// Whether a datagram is RTCP (packet types 192 to 223) rather than RTP.
pub fn is_rtcp(datagram: &[u8]) -> bool {
    datagram.len() >= 8 && (192..=223).contains(&datagram[1])
}

/// How much of an RTP packet `_rtpsize` leaves readable: the fixed header, the CSRCs and the
/// extension's 4-byte header.
pub fn clear_len(packet: &[u8]) -> Option<usize> {
    if packet.len() < 12 || packet[0] >> 6 != 2 {
        return None;
    }
    let csrcs = usize::from(packet[0] & 0x0f) * 4;
    let extension = if packet[0] & 0x10 != 0 { 4 } else { 0 };
    let clear = 12 + csrcs + extension;
    (packet.len() >= clear).then_some(clear)
}

/// A decrypted RTP packet.
#[derive(Debug, PartialEq)]
pub struct Packet<'a> {
    pub payload_type: u8,
    pub marker: bool,
    pub sequence: u16,
    pub timestamp: u32,
    pub ssrc: u32,
    pub payload: &'a [u8],
}

/// Reads a decrypted packet; the payload starts after the extension's body and ends before any
/// padding.
pub fn parse(plain: &[u8]) -> Option<Packet<'_>> {
    let clear = clear_len(plain)?;
    let mut start = clear;
    if plain[0] & 0x10 != 0 {
        start += usize::from(u16::from_be_bytes([plain[clear - 2], plain[clear - 1]])) * 4;
    }
    let mut end = plain.len();
    if plain[0] & 0x20 != 0 {
        end = end.checked_sub(usize::from(*plain.last()?))?;
    }
    if start > end {
        return None;
    }
    Some(Packet {
        payload_type: plain[1] & 0x7f,
        marker: plain[1] & 0x80 != 0,
        sequence: u16::from_be_bytes([plain[2], plain[3]]),
        timestamp: u32::from_be_bytes([plain[4], plain[5], plain[6], plain[7]]),
        ssrc: u32::from_be_bytes([plain[8], plain[9], plain[10], plain[11]]),
        payload: &plain[start..end],
    })
}

/// A frame put back together: Annex B with 4-byte start codes.
#[derive(Debug, PartialEq)]
pub struct Assembled {
    pub timestamp: u32,
    pub data: Vec<u8>,
    /// Packets were lost before it: the picture may be broken until the next keyframe.
    pub after_loss: bool,
}

impl Assembled {
    pub fn keyframe(&self) -> bool {
        nal_units(&self.data).iter().any(|unit| nal_type(unit) == NAL_IDR)
    }
}

struct Partial {
    timestamp: u32,
    /// Payloads by extended sequence number.
    packets: std::collections::BTreeMap<u64, Vec<u8>>,
    /// The sequence number of the packet with the marker bit, the frame's last.
    end: Option<u64>,
    since: Instant,
}

/// Collects packets into frames. Packets may come out of order; a frame is handed over once all
/// of its packets are there, and frames that never complete are dropped.
#[derive(Default)]
pub struct Depacketizer {
    pending: Vec<Partial>,
    /// The highest extended sequence number seen, to extend 16-bit ones across wraps.
    highest: Option<u64>,
    /// The last packet of the last frame handed over.
    last_end: Option<u64>,
    /// Packets went missing since the last frame handed over.
    lost: bool,
    pub lost_frames: u64,
    /// The first extended sequence number seen, and how many packets came: what receiver
    /// reports count losses from.
    first: Option<u64>,
    received: u64,
}

impl Depacketizer {
    fn extend(&mut self, sequence: u16) -> u64 {
        let Some(highest) = self.highest else {
            // Starts high enough that going back never underflows.
            let extended = (1 << 16) + u64::from(sequence);
            self.highest = Some(extended);
            return extended;
        };
        let base = highest & !0xffff;
        let candidates = [base.wrapping_sub(1 << 16), base, base + (1 << 16)].map(|b| b | u64::from(sequence));
        let extended = candidates.into_iter().min_by_key(|c| c.abs_diff(highest)).unwrap_or(highest);
        self.highest = Some(highest.max(extended));
        extended
    }

    /// Packets expected (from the first sequence number to the highest) and packets received.
    pub fn counts(&self) -> (u64, u64) {
        let expected = match (self.first, self.highest) {
            (Some(first), Some(highest)) => highest - first + 1,
            _ => 0,
        };
        (expected, self.received)
    }

    /// The highest sequence number seen, with the count of its wraps above it (RFC 3550's
    /// "extended highest sequence number").
    pub fn highest_sequence(&self) -> u32 {
        self.highest.map_or(0, |highest| (highest - (1 << 16)) as u32)
    }

    /// Takes one packet; returns the frames it completed, oldest first.
    pub fn push(&mut self, packet: &Packet) -> Vec<Assembled> {
        let sequence = self.extend(packet.sequence);
        self.first = Some(self.first.map_or(sequence, |first| first.min(sequence)));
        self.received += 1;
        if self.last_end.is_some_and(|end| sequence <= end) {
            // Late, for a frame already handed over or dropped.
            return Vec::new();
        }
        let partial = match self.pending.iter_mut().position(|p| p.timestamp == packet.timestamp) {
            Some(at) => &mut self.pending[at],
            None => {
                self.pending.push(Partial { timestamp: packet.timestamp, packets: Default::default(), end: None, since: Instant::now() });
                self.pending.last_mut().expect("just pushed")
            }
        };
        partial.packets.insert(sequence, packet.payload.to_vec());
        if packet.marker {
            partial.end = Some(sequence);
        }
        self.collect()
    }

    /// Hands over frames in the order they were sent. The oldest frame goes once it is ready; a
    /// frame that may still miss packets (late ones are common) waits until it is given up on:
    /// when it waited too long or too many frames wait behind it.
    fn collect(&mut self) -> Vec<Assembled> {
        let mut out = Vec::new();
        self.pending.sort_by_key(|p| p.packets.keys().next().copied().unwrap_or(u64::MAX));
        while let Some(oldest) = self.pending.first() {
            let given_up = self.pending.len() > MOST_PENDING || oldest.since.elapsed() > FRAME_TIMEOUT;
            match self.state(oldest) {
                State::Ready => {}
                // Its own packets are all there, but packets before it may not be: it goes, as
                // coming after a loss.
                State::Unsure if given_up => self.lost = true,
                State::Incomplete if given_up => {
                    self.pending.remove(0);
                    self.lost = true;
                    self.lost_frames += 1;
                    continue;
                }
                State::Unsure | State::Incomplete => break,
            }
            let partial = self.pending.remove(0);
            let first = partial.packets.keys().next().copied().unwrap_or_default();
            let after_loss = self.lost || self.last_end.is_some_and(|end| first != end + 1);
            self.last_end = partial.end;
            self.lost = false;
            match assemble(partial.packets.values()) {
                Some(data) => out.push(Assembled { timestamp: partial.timestamp, data, after_loss }),
                None => {
                    self.lost = true;
                    self.lost_frames += 1;
                }
            }
        }
        out
    }

    /// Whether a frame can go. Its packets are known complete from its last one (the marker)
    /// back to its first, but RTP does not mark a frame's first packet: that is only sure when it
    /// follows the last frame handed over, after a loss already counted, or, for the very first
    /// frame, when it starts with the parameter sets a keyframe begins with.
    fn state(&self, partial: &Partial) -> State {
        let (Some(end), Some((&first, payload))) = (partial.end, partial.packets.iter().next()) else { return State::Incomplete };
        let kind = payload.first().map_or(0, |b| b & 0x1f);
        let starts_a_unit = match kind {
            NAL_FU_A => payload.get(1).is_some_and(|header| header & 0x80 != 0),
            0 => false,
            _ => true,
        };
        if !starts_a_unit || end < first || partial.packets.len() as u64 != end - first + 1 {
            return State::Incomplete;
        }
        let starts_with_sets = kind == NAL_SPS || (kind == NAL_STAP_A && payload.get(3).is_some_and(|b| b & 0x1f == NAL_SPS));
        let follows = match self.last_end {
            Some(last) => first == last + 1 || self.lost,
            None => starts_with_sets,
        };
        if follows { State::Ready } else { State::Unsure }
    }
}

enum State {
    Ready,
    Unsure,
    Incomplete,
}

/// The frame from its payloads in order, or `None` when they do not fit together.
fn assemble<'a>(payloads: impl Iterator<Item = &'a Vec<u8>>) -> Option<Vec<u8>> {
    let mut frame = Vec::new();
    let mut in_fragment = false;
    for payload in payloads {
        let indicator = *payload.first()?;
        match indicator & 0x1f {
            1..=23 => {
                frame.extend_from_slice(&[0, 0, 0, 1]);
                frame.extend_from_slice(payload);
                in_fragment = false;
            }
            NAL_STAP_A => {
                let mut rest = &payload[1..];
                while rest.len() >= 2 {
                    let size = usize::from(u16::from_be_bytes([rest[0], rest[1]]));
                    let unit = rest.get(2..2 + size)?;
                    frame.extend_from_slice(&[0, 0, 0, 1]);
                    frame.extend_from_slice(unit);
                    rest = &rest[2 + size..];
                }
                in_fragment = false;
            }
            NAL_FU_A => {
                let header = *payload.get(1)?;
                if header & 0x80 != 0 {
                    frame.extend_from_slice(&[0, 0, 0, 1, (indicator & 0xe0) | (header & 0x1f)]);
                    in_fragment = true;
                } else if !in_fragment {
                    return None;
                }
                frame.extend_from_slice(&payload[2..]);
                if header & 0x40 != 0 {
                    in_fragment = false;
                }
            }
            _ => return None,
        }
    }
    (!frame.is_empty() && !in_fragment).then_some(frame)
}

/// RTCP picture loss indication (RFC 4585 6.3.1): asks the sender of `media` for a keyframe.
pub fn picture_loss(sender: u32, media: u32) -> Vec<u8> {
    let mut packet = vec![0x81, RTCP_PSFB, 0x00, 0x02];
    packet.extend_from_slice(&sender.to_be_bytes());
    packet.extend_from_slice(&media.to_be_bytes());
    packet
}

/// RTCP receiver report (RFC 3550 6.4.2) about `media`: what share of its packets were lost
/// since the last report, how many in all, and the highest sequence number seen.
pub fn receiver_report(sender: u32, media: u32, fraction_lost: u8, lost: u32, highest: u32) -> Vec<u8> {
    let mut packet = vec![0x81, RTCP_RECEIVER_REPORT, 0x00, 0x07];
    packet.extend_from_slice(&sender.to_be_bytes());
    packet.extend_from_slice(&media.to_be_bytes());
    packet.push(fraction_lost);
    packet.extend_from_slice(&lost.min(0x7f_ffff).to_be_bytes()[1..]);
    packet.extend_from_slice(&highest.to_be_bytes());
    // Jitter, last sender report and the delay since it: not tracked.
    packet.extend_from_slice(&[0; 12]);
    packet
}

#[cfg(test)]
mod tests {
    use crate::stream::receive::*;
    use crate::stream::rtp::{payloads, prepare, units};

    /// RTP packets (plain) of a frame, as the stream's sender makes them.
    fn packets(frame: &[u8], sequence: &mut u16, timestamp: u32) -> Vec<Vec<u8>> {
        let (prepared, spans) = prepare(frame);
        let parts = payloads(&units(&prepared, &spans));
        let last = parts.len() - 1;
        parts
            .iter()
            .enumerate()
            .map(|(i, payload)| {
                let mut packet = vec![0x90, (u8::from(i == last) << 7) | 101];
                packet.extend_from_slice(&sequence.to_be_bytes());
                packet.extend_from_slice(&timestamp.to_be_bytes());
                packet.extend_from_slice(&7u32.to_be_bytes());
                packet.extend_from_slice(&[0xbe, 0xde, 0x00, 0x01, 0x62, 0x00, 0x00, 0x0a]);
                packet.extend_from_slice(payload);
                *sequence = sequence.wrapping_add(1);
                packet
            })
            .collect()
    }

    fn frame(kind: u8, size: usize) -> Vec<u8> {
        let mut unit = vec![0, 0, 0, 1, 0x60 | kind];
        unit.extend((0..size).map(|i| (i % 250) as u8 + 1));
        unit
    }

    /// A keyframe as encoders send it: the parameter sets, then the picture.
    fn keyframe(size: usize) -> Vec<u8> {
        let mut frame = vec![0, 0, 0, 1, 0x67, 0x42, 0xc0, 0x1f, 0, 0, 0, 1, 0x68, 0xce, 0x3c, 0x80];
        frame.extend(self::frame(5, size));
        frame
    }

    #[test]
    fn packets_are_read_past_their_extension() {
        let mut sequence = 9;
        let packets = packets(&frame(5, 40), &mut sequence, 1234);
        assert_eq!(clear_len(&packets[0]), Some(16));
        let packet = parse(&packets[0]).unwrap();
        assert_eq!((packet.payload_type, packet.marker, packet.sequence, packet.timestamp, packet.ssrc), (101, true, 9, 1234, 7));
        assert_eq!(packet.payload[0], 0x65);
        assert!(!is_rtcp(&packets[0]));
        assert!(is_rtcp(&picture_loss(1, 2)));
    }

    #[test]
    fn frames_come_back_whole_even_out_of_order() {
        let (key, delta) = (keyframe(5000), frame(1, 300));
        let mut sequence = u16::MAX - 2;
        let mut sent = packets(&key, &mut sequence, 1000);
        sent.extend(packets(&delta, &mut sequence, 4000));
        // Shuffled a little, as the network does, and across the sequence number's wrap.
        sent.swap(1, 3);
        sent.swap(4, 5);
        let mut depacketizer = Depacketizer::default();
        let frames: Vec<Assembled> = sent.iter().flat_map(|p| depacketizer.push(&parse(p).unwrap())).collect();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].data, key);
        assert!(frames[0].keyframe() && !frames[0].after_loss);
        assert_eq!(frames[1].data, delta);
        assert!(!frames[1].keyframe() && !frames[1].after_loss);
        // Across the wrap: the count of wraps sits above the 16 bits.
        assert_eq!(depacketizer.highest_sequence(), (1 << 16) | u32::from(sequence.wrapping_sub(1)));
        assert_eq!(depacketizer.counts(), (sent.len() as u64, sent.len() as u64));
    }

    #[test]
    fn frames_wait_for_their_first_packets() {
        // Every packet backwards: nothing goes until a frame's first packet is there.
        let mut sequence = 7;
        let (key, delta) = (keyframe(4000), frame(1, 3000));
        let mut sent = packets(&key, &mut sequence, 1000);
        sent.reverse();
        let mut later = packets(&delta, &mut sequence, 4000);
        later.reverse();
        sent.extend(later);
        let mut depacketizer = Depacketizer::default();
        let frames: Vec<Assembled> = sent.iter().flat_map(|p| depacketizer.push(&parse(p).unwrap())).collect();
        assert_eq!(frames.iter().map(|f| &f.data).collect::<Vec<_>>(), vec![&key, &delta]);
        assert!(frames.iter().all(|f| !f.after_loss));
    }

    #[test]
    fn a_lost_packet_drops_its_frame_and_flags_the_next() {
        let mut sequence = 100;
        let mut sent = packets(&keyframe(500), &mut sequence, 0);
        let mut broken = packets(&frame(1, 5000), &mut sequence, 1000);
        broken.remove(2);
        sent.extend(broken);
        // The frames after it wait for the missing packet, until too many wait.
        for n in 0..MOST_PENDING as u32 {
            sent.extend(packets(&frame(1, 300), &mut sequence, 4000 + n * 3000));
        }
        let mut depacketizer = Depacketizer::default();
        let frames: Vec<Assembled> = sent.iter().flat_map(|p| depacketizer.push(&parse(p).unwrap())).collect();
        assert_eq!(frames.len(), 1 + MOST_PENDING);
        assert!(frames[0].keyframe() && !frames[0].after_loss);
        assert!(frames[1].after_loss);
        assert!(frames[2..].iter().all(|f| !f.after_loss && !f.keyframe()));
        assert_eq!(depacketizer.lost_frames, 1);
    }

    #[test]
    fn aggregates_are_split_into_their_units() {
        let mut payload = vec![NAL_STAP_A];
        for unit in [&[0x67u8, 1, 2][..], &[0x68, 3]] {
            payload.extend_from_slice(&(unit.len() as u16).to_be_bytes());
            payload.extend_from_slice(unit);
        }
        assert_eq!(assemble([payload].iter()), Some(vec![0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x68, 3]));
    }

    #[test]
    fn feedback_packets_have_their_lengths() {
        assert_eq!(picture_loss(1, 2).len(), (2 + 1) * 4);
        assert_eq!(receiver_report(1, 2, 0, 0, 0).len(), (7 + 1) * 4);
    }
}
