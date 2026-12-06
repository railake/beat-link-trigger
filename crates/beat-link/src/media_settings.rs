//! The display settings of rekordbox media, which decide the colors a player
//! draws waveforms in.
//!
//! A player draws a track's waveforms in the WAVEFORM COLOR (Blue, RGB or
//! 3Band) chosen in the device settings of the media the track came from:
//! `PIONEER/DEVSETTING.DAT` on a USB stick or SD card, or rekordbox's own
//! settings when the track comes from a linked computer. The player asks the
//! media's owner for those settings with a device-settings request (packet
//! type `0x46`, sent to the status port), and the owner answers with a 72-byte
//! device-settings response (`0x47`) carrying the 32-byte body of
//! `DEVSETTING.DAT`. We ask the same question, so that we can draw a deck's
//! waveforms the way the deck draws them.
//!
//! The layouts come from rbxport (chrisle/rbxport: `rbl-devices/src/settings.rs`
//! and `rbl-prolink/src/lib.rs`), which checked them against a real export and
//! against packets captured from a CDJ-3000 linked to it.

use crate::data::WaveformStyle;
use crate::packets::{CdjStatus, TrackSourceSlot, TrackType};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// The body offset of the WAVEFORM COLOR setting.
const BODY_WAVEFORM_COLOR: usize = 10;

/// Length of `DEVSETTING.DAT`.
const DEVSETTING_LENGTH: usize = 140;
/// Where the 32-byte body starts in `DEVSETTING.DAT`.
const DEVSETTING_BODY: usize = 0x68;
/// Length of the settings body.
const BODY_LENGTH: usize = 32;

/// Length of a device-settings response.
const RESPONSE_LENGTH: usize = 0x48;
/// The device number of the media owner that sent a response.
const RESPONSE_OWNER: usize = 0x21;
/// The slot a response describes.
const RESPONSE_SLOT: usize = 0x25;
/// Where the body starts in a response.
const RESPONSE_BODY: usize = 0x28;

/// How long to wait for an answer before asking again.
const RETRY_AFTER: Duration = Duration::from_secs(2);
/// How many times to ask a silent owner before waiting for the next track load.
const MAX_TRIES: u8 = 3;

/// Interpret a WAVEFORM COLOR setting value.
pub fn waveform_style_from_setting(value: u8) -> Option<WaveformStyle> {
    match value {
        1 => Some(WaveformStyle::Blue),
        3 => Some(WaveformStyle::Rgb),
        4 => Some(WaveformStyle::ThreeBand),
        _ => None,
    }
}

/// CRC-16/XMODEM (polynomial 0x1021, initial value 0), which guards the body
/// of `DEVSETTING.DAT`.
fn crc16_xmodem(bytes: &[u8]) -> u16 {
    bytes.iter().fold(0u16, |crc, byte| {
        (0..8).fold(crc ^ (u16::from(*byte) << 8), |crc, _| {
            if crc & 0x8000 == 0 {
                crc << 1
            } else {
                (crc << 1) ^ 0x1021
            }
        })
    })
}

/// The WAVEFORM COLOR stored in a `PIONEER/DEVSETTING.DAT` file, or `None` when
/// the file is not one we understand (wrong length or checksum, unknown color).
pub fn waveform_style_from_devsetting(file: &[u8]) -> Option<WaveformStyle> {
    if file.len() != DEVSETTING_LENGTH {
        return None;
    }
    let body = &file[DEVSETTING_BODY..DEVSETTING_BODY + BODY_LENGTH];
    let stored = u16::from_le_bytes([
        file[DEVSETTING_BODY + BODY_LENGTH],
        file[DEVSETTING_BODY + BODY_LENGTH + 1],
    ]);
    if stored != crc16_xmodem(body) {
        return None;
    }
    waveform_style_from_setting(body[BODY_WAVEFORM_COLOR])
}

/// The payload (from byte `0x1f`) of a device-settings request asking about
/// the media in `slot`, sent by device `our_number`. It copies a request a
/// CDJ-3000 sent to a linked rekordbox, whose last byte (`e4`) has no known
/// meaning.
pub fn request_payload(our_number: u8, slot: TrackSourceSlot) -> [u8; 9] {
    [
        0x01,
        0x00,
        our_number,
        0x00,
        0x04,
        our_number,
        slot.protocol_value(),
        0x00,
        0xe4,
    ]
}

/// What a device-settings response says: who sent it, the slot it describes
/// (as the owner reports it), and the WAVEFORM COLOR.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingsResponse {
    pub owner: u8,
    pub slot: u8,
    pub waveform_style: Option<WaveformStyle>,
}

/// Read a device-settings response (packet type `0x47`). The body's fields keep
/// their `DEVSETTING.DAT` offsets; only its integers change byte order.
pub fn parse_response(packet: &[u8]) -> Option<SettingsResponse> {
    if packet.len() < RESPONSE_LENGTH {
        return None;
    }
    Some(SettingsResponse {
        owner: packet[RESPONSE_OWNER],
        slot: packet[RESPONSE_SLOT],
        waveform_style: waveform_style_from_setting(packet[RESPONSE_BODY + BODY_WAVEFORM_COLOR]),
    })
}

/// The media holding a player's loaded track, as (owner device number, slot),
/// when it is rekordbox media that has device settings.
pub fn media_of(status: &CdjStatus) -> Option<(u8, TrackSourceSlot)> {
    let slot = status.track_source_slot;
    let has_settings = matches!(
        slot,
        TrackSourceSlot::SdSlot
            | TrackSourceSlot::UsbSlot
            | TrackSourceSlot::Usb2Slot
            | TrackSourceSlot::Collection
    );
    (status.track_type == TrackType::Rekordbox && status.track_source_player != 0 && has_settings)
        .then_some((status.track_source_player, slot))
}

type MediaKey = (u8, u8);

fn key(owner: u8, slot: TrackSourceSlot) -> MediaKey {
    (owner, slot.protocol_value())
}

#[derive(Debug, Clone, Copy)]
struct Request {
    last: Instant,
    tries: u8,
    answered: bool,
}

#[derive(Default)]
struct State {
    /// The WAVEFORM COLOR each piece of media reported.
    known: HashMap<MediaKey, WaveformStyle>,
    /// Our questions to each piece of media.
    requests: HashMap<MediaKey, Request>,
    /// The track each player had loaded when we last looked: (media, rekordbox id).
    loaded: HashMap<u8, (MediaKey, u32)>,
}

/// Remembers the WAVEFORM COLOR of the media players load tracks from, and
/// decides when to ask for it.
#[derive(Default)]
pub struct MediaSettings {
    state: Mutex<State>,
}

impl MediaSettings {
    pub fn new() -> Self {
        Self::default()
    }

    /// Given a player's status, the media whose settings we should ask for
    /// now, if any. We ask whenever the player loads a different track (the
    /// media or its settings may have changed), retrying a few times when the
    /// owner does not answer.
    pub fn request_due(&self, status: &CdjStatus, now: Instant) -> Option<(u8, TrackSourceSlot)> {
        let (owner, slot) = media_of(status)?;
        let media = key(owner, slot);
        let mut state = self.state.lock();
        let loaded = (media, status.rekordbox_id);
        let reloaded = state.loaded.insert(status.device_number(), loaded) != Some(loaded);
        let request = state.requests.entry(media).or_insert(Request {
            last: now,
            tries: 0,
            answered: false,
        });
        if reloaded {
            *request = Request {
                last: now,
                tries: 0,
                answered: false,
            };
        }
        let waiting = request.tries > 0 && now.duration_since(request.last) < RETRY_AFTER;
        if request.answered || request.tries >= MAX_TRIES || waiting {
            return None;
        }
        request.tries += 1;
        request.last = now;
        Some((owner, slot))
    }

    /// Record a device-settings response, returning the media it was taken to
    /// describe. When the slot it names is not one we asked about, it answers
    /// every open question to that owner (or, with none open, describes the
    /// slot it names).
    pub fn record(&self, response: SettingsResponse) -> Vec<MediaKey> {
        let mut state = self.state.lock();
        let named = (response.owner, response.slot);
        let open: Vec<MediaKey> = state
            .requests
            .iter()
            .filter(|(k, r)| k.0 == response.owner && !r.answered)
            .map(|(k, _)| *k)
            .collect();
        let answers = if state.requests.contains_key(&named) || open.is_empty() {
            vec![named]
        } else {
            open
        };
        for media in &answers {
            if let Some(request) = state.requests.get_mut(media) {
                request.answered = true;
            }
            match response.waveform_style {
                Some(style) => state.known.insert(*media, style),
                None => state.known.remove(media),
            };
        }
        answers
    }

    /// The WAVEFORM COLOR of the media in `slot` of device `owner`, once known.
    pub fn waveform_style(&self, owner: u8, slot: TrackSourceSlot) -> Option<WaveformStyle> {
        self.state.lock().known.get(&key(owner, slot)).copied()
    }

    /// Forget everything, as when going offline.
    pub fn clear(&self) {
        *self.state.lock() = State::default();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    /// rbxport's device-settings response for a 3Band stick, as a CDJ-3000 received it.
    const RESPONSE_3BAND: &str = "5173707431576d4a4f4c4772656b6f7264626f7800000000000000000000000101110024110400001234567800000001010104010101000002000000000000000000000000000000";
    /// A CDJ-3000 (player 1) asking a linked rekordbox for its settings.
    const CDJ_3000_REQUEST: &str =
        "5173707431576d4a4f4c4643444a2d333030300000000000000000000000000100010004010400e4";

    /// A `DEVSETTING.DAT` choosing the WAVEFORM COLOR `color`, laid out as
    /// rekordbox writes it.
    pub(crate) fn devsetting(color: u8) -> Vec<u8> {
        let mut file = vec![0u8; DEVSETTING_LENGTH];
        file[0] = 0x60;
        file[4..14].copy_from_slice(b"PIONEER DJ");
        file[0x24..0x2d].copy_from_slice(b"rekordbox");
        file[0x64] = 32;
        let body = [
            0x78, 0x56, 0x34, 0x12, 0x01, 0, 0, 0, 0x01, 0x01, color, 0x01, 0x01, 0x01,
        ];
        file[DEVSETTING_BODY..DEVSETTING_BODY + body.len()].copy_from_slice(&body);
        let crc = crc16_xmodem(&file[DEVSETTING_BODY..DEVSETTING_BODY + BODY_LENGTH]);
        file[DEVSETTING_BODY + BODY_LENGTH..DEVSETTING_BODY + BODY_LENGTH + 2]
            .copy_from_slice(&crc.to_le_bytes());
        file
    }

    fn status_with(player: u8, source: u8, slot: TrackSourceSlot, id: u32) -> CdjStatus {
        crate::packets::CdjStatusBuilder {
            device_number: player,
            track_source_player: source,
            track_source_slot: slot,
            track_type: TrackType::Rekordbox,
            rekordbox_id: id,
            ..Default::default()
        }
        .build()
    }

    #[test]
    fn requests_match_what_a_cdj_3000_sends() {
        let packet = crate::util::build_packet(
            crate::util::PacketType::DeviceSettingsRequest,
            b"CDJ-3000",
            &request_payload(1, TrackSourceSlot::Collection),
        );
        assert_eq!(packet, hex(CDJ_3000_REQUEST));
    }

    #[test]
    fn responses_carry_the_waveform_color() {
        let response = parse_response(&hex(RESPONSE_3BAND)).unwrap();
        assert_eq!(
            response,
            SettingsResponse {
                owner: 0x11,
                slot: 4,
                waveform_style: Some(WaveformStyle::ThreeBand)
            }
        );
        assert_eq!(parse_response(&hex(RESPONSE_3BAND)[..0x40]), None);
    }

    #[test]
    fn devsetting_files_carry_the_waveform_color() {
        assert_eq!(
            waveform_style_from_devsetting(&devsetting(1)),
            Some(WaveformStyle::Blue)
        );
        assert_eq!(
            waveform_style_from_devsetting(&devsetting(3)),
            Some(WaveformStyle::Rgb)
        );
        assert_eq!(
            waveform_style_from_devsetting(&devsetting(4)),
            Some(WaveformStyle::ThreeBand)
        );
        let mut damaged = devsetting(3);
        damaged[DEVSETTING_BODY + BODY_WAVEFORM_COLOR] = 4;
        assert_eq!(
            waveform_style_from_devsetting(&damaged),
            None,
            "a body that fails its checksum is not trusted"
        );
        assert_eq!(waveform_style_from_devsetting(&devsetting(3)[..100]), None);
    }

    #[test]
    fn asks_once_per_track_load_and_retries_silence() {
        let settings = MediaSettings::new();
        let t0 = Instant::now();
        let deck = status_with(2, 3, TrackSourceSlot::UsbSlot, 100);
        assert_eq!(
            settings.request_due(&deck, t0),
            Some((3, TrackSourceSlot::UsbSlot))
        );
        assert_eq!(
            settings.request_due(&deck, t0 + Duration::from_millis(500)),
            None,
            "waits for an answer"
        );
        assert_eq!(
            settings.request_due(&deck, t0 + RETRY_AFTER * 2),
            Some((3, TrackSourceSlot::UsbSlot)),
            "asks again"
        );
        assert_eq!(
            settings.request_due(&deck, t0 + RETRY_AFTER * 4),
            Some((3, TrackSourceSlot::UsbSlot))
        );
        assert_eq!(
            settings.request_due(&deck, t0 + RETRY_AFTER * 6),
            None,
            "gives up on a silent owner"
        );
        let next_track = status_with(2, 3, TrackSourceSlot::UsbSlot, 101);
        assert_eq!(
            settings.request_due(&next_track, t0 + RETRY_AFTER * 7),
            Some((3, TrackSourceSlot::UsbSlot)),
            "a new track asks again"
        );
    }

    #[test]
    fn answers_are_remembered_per_media() {
        let settings = MediaSettings::new();
        let now = Instant::now();
        let deck = status_with(1, 17, TrackSourceSlot::Collection, 5);
        settings.request_due(&deck, now);
        let answered = settings.record(parse_response(&hex(RESPONSE_3BAND)).unwrap());
        assert_eq!(answered, vec![(17, 4)]);
        assert_eq!(
            settings.waveform_style(17, TrackSourceSlot::Collection),
            Some(WaveformStyle::ThreeBand)
        );
        assert_eq!(
            settings.request_due(&deck, now + RETRY_AFTER * 2),
            None,
            "no need to ask again"
        );
        assert_eq!(settings.waveform_style(17, TrackSourceSlot::UsbSlot), None);
    }

    #[test]
    fn an_answer_naming_another_slot_answers_the_open_question() {
        let settings = MediaSettings::new();
        settings.request_due(
            &status_with(1, 3, TrackSourceSlot::UsbSlot, 5),
            Instant::now(),
        );
        let answered = settings.record(SettingsResponse {
            owner: 3,
            slot: 0,
            waveform_style: Some(WaveformStyle::Rgb),
        });
        assert_eq!(answered, vec![(3, 3)]);
        assert_eq!(
            settings.waveform_style(3, TrackSourceSlot::UsbSlot),
            Some(WaveformStyle::Rgb)
        );
    }

    #[test]
    fn only_rekordbox_tracks_on_media_have_settings() {
        let mut cd = status_with(1, 1, TrackSourceSlot::CdSlot, 1);
        assert_eq!(media_of(&cd), None);
        cd.track_source_slot = TrackSourceSlot::UsbSlot;
        cd.track_type = TrackType::Unanalyzed;
        assert_eq!(media_of(&cd), None);
        cd.track_type = TrackType::Rekordbox;
        assert_eq!(media_of(&cd), Some((1, TrackSourceSlot::UsbSlot)));
    }
}
