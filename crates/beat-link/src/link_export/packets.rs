//! The UDP packets a rekordbox Link Export source sends and answers.
//!
//! Two families share the DJ Link header (the ten-byte magic, then a kind
//! byte). On the announcement port (50000) a subtype byte follows the kind and
//! then the twenty-byte device name; on the status port (50002) the name
//! follows the kind directly. Layouts follow what rekordbox 7 sends a
//! CDJ-3000, as documented by the open protocol analyses of rekordbox's Link
//! Export mode.

use std::net::Ipv4Addr;

/// The ten bytes every DJ Link packet starts with.
pub const MAGIC: [u8; 10] = [0x51, 0x73, 0x70, 0x74, 0x31, 0x57, 0x6d, 0x4a, 0x4f, 0x4c];
/// The name rekordbox announces, which players show as the Link source.
pub const REKORDBOX_NAME: &str = "rekordbox";
/// The device type players treat as a rekordbox computer.
pub const DEVICE_TYPE_REKORDBOX: u8 = 0x04;
/// The numbers rekordbox claims at startup, in order. It settles on the first
/// of 17 and 18 that is free.
pub const CLAIM_NUMBERS: [u8; 6] = [0x11, 0x12, 0x29, 0x2a, 0x2b, 0x2c];
/// The numbers a Link source may end up with.
pub const PREFERRED_NUMBERS: [u8; 2] = [0x11, 0x12];
/// The media slot players ask a rekordbox source about.
pub const SLOT_COLLECTION: u8 = 0x04;
/// The slot older players ask about instead.
pub const SLOT_COLLECTION_LEGACY: u8 = 0x03;
/// A track analysed by rekordbox.
pub const TRACK_TYPE_REKORDBOX: u8 = 0x01;

const NAME_LEN: usize = 20;
const KEEP_ALIVE_LEN: usize = 0x36;
const STATUS_LEN: usize = 0x38;
const GREETING_LEN: usize = 0x30;
const IDENTITY_LEN: usize = 296;
const MEDIA_RESPONSE_LEN: usize = 0xc0;
const PROPERTY_RESPONSE_LEN: usize = 0x2c;
const SETTINGS_RESPONSE_LEN: usize = 0x48;
const LOAD_TRACK_LEN: usize = 0x58;

/// Kinds of announcement-port packets we deal with.
pub mod announce_kind {
    pub const CLAIM_STAGE1: u8 = 0x00;
    pub const CLAIM_STAGE2: u8 = 0x02;
    pub const NUMBER_IN_USE: u8 = 0x03;
    pub const KEEP_ALIVE: u8 = 0x06;
}

/// Kinds of status-port packets we deal with.
pub mod status_kind {
    pub const MEDIA_QUERY: u8 = 0x05;
    pub const MEDIA_RESPONSE: u8 = 0x06;
    pub const PLAYER_STATUS: u8 = 0x0a;
    pub const IDENTITY_QUERY: u8 = 0x10;
    pub const IDENTITY: u8 = 0x11;
    pub const GREETING: u8 = 0x16;
    pub const LOAD_TRACK: u8 = 0x19;
    pub const LOAD_TRACK_ACK: u8 = 0x1a;
    pub const STATUS: u8 = 0x29;
    pub const PROPERTY_QUERY: u8 = 0x30;
    pub const PROPERTY_RESPONSE: u8 = 0x31;
    pub const SETTINGS_REQUEST: u8 = 0x46;
    pub const SETTINGS_RESPONSE: u8 = 0x47;
}

/// The kind byte of a DJ Link packet, if it is one.
pub fn kind_of(packet: &[u8]) -> Option<u8> {
    (packet.len() > MAGIC.len() && packet[..MAGIC.len()] == MAGIC).then(|| packet[MAGIC.len()])
}

fn padded_name(name: &str) -> [u8; NAME_LEN] {
    let mut out = [0u8; NAME_LEN];
    for (slot, byte) in out.iter_mut().zip(name.bytes()) {
        *slot = byte;
    }
    out
}

/// The header of an announcement-port packet: magic, kind, subtype, name.
fn announce_header(kind: u8, subtype: u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(0x40);
    out.extend_from_slice(&MAGIC);
    out.push(kind);
    out.push(subtype);
    out.extend_from_slice(&padded_name(REKORDBOX_NAME));
    out
}

/// The header of a status-port packet: magic, kind, name.
fn status_header(kind: u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(0x60);
    out.extend_from_slice(&MAGIC);
    out.push(kind);
    out.extend_from_slice(&padded_name(REKORDBOX_NAME));
    out
}

fn utf16_be(text: &str, max_units: usize) -> Vec<u8> {
    text.encode_utf16()
        .take(max_units)
        .flat_map(u16::to_be_bytes)
        .collect()
}

/// Our keep-alive, broadcast every two seconds once we have a number.
pub fn keep_alive(number: u8, mac: [u8; 6], ip: Ipv4Addr, peers: u8) -> Vec<u8> {
    let mut out = announce_header(announce_kind::KEEP_ALIVE, 0x00);
    out.extend_from_slice(&[0x01, 0x03, 0x00, KEEP_ALIVE_LEN as u8, number, 0x01]);
    out.extend_from_slice(&mac);
    out.extend_from_slice(&ip.octets());
    out.extend_from_slice(&[peers, 0x01, 0x00, 0x00, DEVICE_TYPE_REKORDBOX, 0x08]);
    debug_assert_eq!(out.len(), KEEP_ALIVE_LEN);
    out
}

/// One of the three first-stage claims that open the startup ladder.
pub fn claim_stage1(mac: [u8; 6], counter: u8) -> Vec<u8> {
    let mut out = announce_header(announce_kind::CLAIM_STAGE1, 0x00);
    out.extend_from_slice(&[0x01, 0x03, 0x00, 0x2c, counter, DEVICE_TYPE_REKORDBOX]);
    out.extend_from_slice(&mac);
    out
}

/// A second-stage claim (a probe) for one device number.
pub fn claim_stage2(mac: [u8; 6], ip: Ipv4Addr, number: u8, counter: u8) -> Vec<u8> {
    let mut out = announce_header(announce_kind::CLAIM_STAGE2, 0x00);
    out.extend_from_slice(&[0x01, 0x03, 0x00, 0x32]);
    out.extend_from_slice(&ip.octets());
    out.extend_from_slice(&mac);
    out.extend_from_slice(&[number, counter, DEVICE_TYPE_REKORDBOX, 0x01]);
    out
}

/// Our answer to another device probing the number we hold.
pub fn number_in_use(number: u8, counter: u8) -> Vec<u8> {
    let mut out = announce_header(announce_kind::NUMBER_IN_USE, 0x00);
    out.extend_from_slice(&[0x01, 0x03, 0x00, 0x27, number, counter, 0x01]);
    out
}

/// A probe another device sent for a number: (its address, the number).
pub fn decode_probe(packet: &[u8]) -> Option<(Ipv4Addr, u8, u8)> {
    if kind_of(packet)? != announce_kind::CLAIM_STAGE2 || packet.len() < 0x32 || packet[0x0b] > 1 {
        return None;
    }
    let ip = Ipv4Addr::new(packet[0x24], packet[0x25], packet[0x26], packet[0x27]);
    Some((ip, packet[0x2e], packet[0x2f]))
}

/// The number another device says is in use.
pub fn decode_number_in_use(packet: &[u8]) -> Option<u8> {
    (kind_of(packet)? == announce_kind::NUMBER_IN_USE && packet.len() >= 0x27).then(|| packet[0x24])
}

/// What a status broadcast says about the tempo on the link.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StatusFacts {
    pub bpm_x100: u16,
    pub beat: u8,
}

/// The mixer-style status a Link source broadcasts five times a second.
pub fn status(number: u8, facts: StatusFacts) -> Vec<u8> {
    let mut out = status_header(status_kind::STATUS);
    out.extend_from_slice(&[0x01, 0x01, number, 0x00, 0x38, number]);
    let tempo_valid = if facts.bpm_x100 != 0 { 0x80 } else { 0x00 };
    out.extend_from_slice(&[0x00, 0x00, 0xc0, 0x00, 0x10, 0x00, 0x00, tempo_valid, 0x00]);
    out.extend_from_slice(&facts.bpm_x100.to_be_bytes());
    out.extend_from_slice(&[0x00, 0x10, 0x00, 0x00, 0x00, 0x09, 0xff, facts.beat]);
    debug_assert_eq!(out.len(), STATUS_LEN);
    out
}

/// The greeting unicast to a player the first time it reports in.
pub fn greeting(number: u8) -> Vec<u8> {
    let mut out = status_header(status_kind::GREETING);
    out.extend_from_slice(&[0x01, 0x01, number]);
    out.resize(GREETING_LEN, 0);
    out
}

/// Our answer to a player's identity packet. Until it hears this a player
/// keeps asking and never lists the Link source.
pub fn identity(number: u8, computer_name: &str) -> Vec<u8> {
    let mut out = status_header(status_kind::IDENTITY);
    out.extend_from_slice(&[0x01, 0x01, number, 0x01, 0x04, number, 0x01, 0x00, 0x00]);
    out.extend_from_slice(&utf16_be(computer_name, (IDENTITY_LEN - 0x28) / 2));
    out.resize(IDENTITY_LEN, 0);
    out
}

/// A player's question about one slot of one device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaQuery {
    pub from: Ipv4Addr,
    pub device: u8,
    pub slot: u8,
}

pub fn decode_media_query(packet: &[u8]) -> Option<MediaQuery> {
    if kind_of(packet)? != status_kind::MEDIA_QUERY || packet.len() < 0x30 {
        return None;
    }
    Some(MediaQuery {
        from: Ipv4Addr::new(packet[0x24], packet[0x25], packet[0x26], packet[0x27]),
        device: packet[0x2b],
        slot: packet[0x2f],
    })
}

/// Our answer to a media query about the collection slot.
pub fn media_response(number: u8, slot: u8, tracks: u32, playlists: u32) -> Vec<u8> {
    let mut out = status_header(status_kind::MEDIA_RESPONSE);
    out.extend_from_slice(&[0x01, 0x01, number]);
    out.extend_from_slice(&((MEDIA_RESPONSE_LEN - 0x24) as u16).to_be_bytes());
    out.extend_from_slice(&u32::from(number).to_be_bytes());
    out.extend_from_slice(&u32::from(slot).to_be_bytes());
    let mut name = utf16_be(REKORDBOX_NAME, 31);
    name.resize(0x40, 0);
    out.extend_from_slice(&name);
    out.resize(0xa4, 0);
    out.extend_from_slice(&tracks.to_be_bytes());
    out.extend_from_slice(&[0x00, 0x00, 0x01, 0x01]);
    out.extend_from_slice(&playlists.to_be_bytes());
    out.resize(MEDIA_RESPONSE_LEN, 0);
    out
}

/// Our answer to an RX3-style device property query.
pub fn property_response(number: u8) -> Vec<u8> {
    let mut out = status_header(status_kind::PROPERTY_RESPONSE);
    out.extend_from_slice(&[0x01, 0x03, number, 0x00, 0x08, 0x06]);
    out.resize(PROPERTY_RESPONSE_LEN, 0);
    out
}

/// How players should draw what we send them (rekordbox's "My Settings").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplaySettings {
    /// 1 half, 2 full.
    pub overview_waveform: u8,
    /// 1 blue, 3 RGB, 4 three-band.
    pub waveform_color: u8,
    /// 1 classic, 2 alphanumeric.
    pub key_display: u8,
    /// 1 center, 2 left.
    pub waveform_position: u8,
}

impl Default for DisplaySettings {
    fn default() -> Self {
        DisplaySettings {
            overview_waveform: 1,
            waveform_color: 3,
            key_display: 1,
            waveform_position: 1,
        }
    }
}

/// Our answer to a player's device settings request.
pub fn settings_response(number: u8, settings: DisplaySettings) -> Vec<u8> {
    let mut out = status_header(status_kind::SETTINGS_RESPONSE);
    out.extend_from_slice(&[0x01, 0x01, number, 0x00, 0x24, number, 0x04, 0x00, 0x00]);
    // The device stores the body's words little-endian; on the wire they are
    // big-endian, so the marker reads 12 34 56 78 and the version 00 00 00 01.
    out.extend_from_slice(&0x1234_5678u32.to_be_bytes());
    out.extend_from_slice(&1u32.to_be_bytes());
    let mut body = [0u8; 16];
    body[0] = 1;
    body[1] = settings.overview_waveform;
    body[2] = settings.waveform_color;
    body[3] = 1;
    body[4] = settings.key_display;
    body[5] = settings.waveform_position;
    body[8] = 2;
    out.extend_from_slice(&body);
    out.resize(SETTINGS_RESPONSE_LEN, 0);
    out
}

/// Tell a player to load one of our tracks.
pub fn load_track(from: u8, to_player: u8, track_id: u32) -> Vec<u8> {
    let mut out = status_header(status_kind::LOAD_TRACK);
    out.extend_from_slice(&[0x01, 0x01, from, 0x00, 0x34]);
    out.extend_from_slice(&[
        from,
        0x00,
        0x00,
        0x00,
        from,
        SLOT_COLLECTION,
        TRACK_TYPE_REKORDBOX,
        0x00,
    ]);
    out.extend_from_slice(&track_id.to_be_bytes());
    out.resize(LOAD_TRACK_LEN, 0);
    out[0x33] = 0x32;
    out[0x40] = to_player.saturating_sub(1);
    out[0x4b] = 0x32;
    out
}

/// The device number a player's status packet comes from.
pub fn player_status_number(packet: &[u8]) -> Option<u8> {
    (kind_of(packet)? == status_kind::PLAYER_STATUS && packet.len() > 0x21).then(|| packet[0x21])
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAC: [u8; 6] = [0x10, 0x20, 0x30, 0x40, 0x50, 0x60];
    const IP: Ipv4Addr = Ipv4Addr::new(169, 254, 1, 2);

    #[test]
    fn keep_alive_has_the_rekordbox_layout() {
        let p = keep_alive(0x11, MAC, IP, 3);
        assert_eq!(p.len(), 0x36);
        assert_eq!(kind_of(&p), Some(announce_kind::KEEP_ALIVE));
        assert_eq!(&p[0x0c..0x15], b"rekordbox");
        assert_eq!(p[0x24], 0x11);
        assert_eq!(&p[0x26..0x2c], &MAC);
        assert_eq!(&p[0x2c..0x30], &IP.octets());
        assert_eq!(p[0x30], 3);
        assert_eq!(&p[0x31..], &[0x01, 0x00, 0x00, 0x04, 0x08]);
    }

    #[test]
    fn claims_have_their_measured_lengths() {
        assert_eq!(claim_stage1(MAC, 1).len(), 0x2c);
        let probe = claim_stage2(MAC, IP, 0x12, 4);
        assert_eq!(probe.len(), 0x32);
        assert_eq!(decode_probe(&probe), Some((IP, 0x12, 4)));
        let in_use = number_in_use(0x11, 2);
        assert_eq!(in_use.len(), 0x27);
        assert_eq!(decode_number_in_use(&in_use), Some(0x11));
    }

    #[test]
    fn status_port_packets_have_their_measured_lengths() {
        assert_eq!(
            status(
                0x11,
                StatusFacts {
                    bpm_x100: 12800,
                    beat: 2
                }
            )
            .len(),
            0x38
        );
        assert_eq!(greeting(0x11).len(), 0x30);
        let id = identity(0x11, "Studio Mac");
        assert_eq!(id.len(), 296);
        assert_eq!(&id[0x28..0x2c], &[0x00, b'S', 0x00, b't']);
        assert_eq!(property_response(0x11).len(), 0x2c);
        assert_eq!(
            settings_response(0x11, DisplaySettings::default()).len(),
            0x48
        );
    }

    #[test]
    fn media_response_carries_counts_big_endian() {
        let p = media_response(0x11, SLOT_COLLECTION, 1234, 56);
        assert_eq!(p.len(), 0xc0);
        assert_eq!(&p[0xa4..0xa8], &1234u32.to_be_bytes());
        assert_eq!(&p[0xac..0xb0], &56u32.to_be_bytes());
        assert_eq!(&p[0x24..0x28], &0x11u32.to_be_bytes());
        assert_eq!(&p[0x28..0x2c], &4u32.to_be_bytes(), "the slot");
        assert_eq!(
            &p[0x2c..0x30],
            &[0x00, b'r', 0x00, b'e'],
            "the name, UTF-16BE"
        );
    }

    #[test]
    fn load_track_names_us_as_the_source() {
        let p = load_track(0x11, 3, 0x0102_0304);
        assert_eq!(p.len(), 0x58);
        assert_eq!(kind_of(&p), Some(status_kind::LOAD_TRACK));
        assert_eq!(p[0x21], 0x11);
        assert_eq!(
            &p[0x28..0x2b],
            &[0x11, SLOT_COLLECTION, TRACK_TYPE_REKORDBOX]
        );
        assert_eq!(&p[0x2c..0x30], &[1, 2, 3, 4]);
        assert_eq!(p[0x40], 2);
    }

    #[test]
    fn media_query_is_decoded() {
        let mut p = status_header(status_kind::MEDIA_QUERY);
        p.resize(0x30, 0);
        p[0x24..0x28].copy_from_slice(&IP.octets());
        p[0x2b] = 0x11;
        p[0x2f] = SLOT_COLLECTION;
        assert_eq!(
            decode_media_query(&p),
            Some(MediaQuery {
                from: IP,
                device: 0x11,
                slot: 4
            })
        );
    }
}
