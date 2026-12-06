//! Presents a virtual player on the network so the real players will send us status
//! updates, and (optionally) behaves like a real player: sending status, beats,
//! becoming tempo master, and responding to sync commands.
//! Port of `org.deepsymmetry.beatlink.VirtualCdj`, including the Opus Quad
//! compatibility modes that Java implements in `VirtualRekordbox`.
//!
//! When an Opus Quad is on the network there are two ways to work with it:
//!
//! * **rekordbox lighting mode** ([`CompatibilityMode::OpusLighting`]): we pose as
//!   rekordbox asking for lighting data. The Opus Quad then sends status packets for
//!   its four decks and, when a track is loaded, the track's phrase analysis (PSSI),
//!   which we match against attached metadata archives to identify the track (the
//!   ids it reports are not usable on their own).
//! * **Device Library Plus mode** ([`CompatibilityMode::OpusDatabase`]): when a
//!   Device Library Plus database key is configured we join normally, and the ids the
//!   Opus Quad reports are looked up directly in the `exportLibrary.db` of the archive.

use crate::archive::MetadataArchives;
use crate::beat_finder::{BeatFinder, MasterHandoff, SyncCommand};
use crate::data::WaveformStyle;
use crate::device_finder::{DeviceFinder, SpecialAnnouncement};
use crate::listeners::ListenerSet;
use crate::media_settings::{self, MediaSettings};
use crate::metronome::{self, Metronome, Snapshot};
use crate::network::{self, InterfaceAddress};
use crate::packets::{
    Beat, CdjStatus, DeviceAnnouncement, DeviceReference, DeviceUpdate, MixerStatus,
    TrackSourceSlot, TrackType, BEAT_PAYLOAD,
};
use crate::player_number::{self, FreeNumberWatch, YieldedNumbers};
use crate::player_settings::PlayerSettings;
use crate::util::{self, PacketType};
use parking_lot::{Mutex, RwLock};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io;
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::{Arc, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const DEVICE_NAME_OFFSET: usize = 0x0c;
const DEVICE_NAME_LENGTH: usize = 0x14;
const DEVICE_NUMBER_OFFSET: usize = 0x24;
const MAC_ADDRESS_OFFSET: usize = 0x26;
const IP_ADDRESS_OFFSET: usize = 0x2c;

const KEEP_ALIVE_TEMPLATE: [u8; 0x36] = [
    0x51, 0x73, 0x70, 0x74, 0x31, 0x57, 0x6d, 0x4a, 0x4f, 0x4c, 0x06, 0x00, 0x62, 0x65, 0x61, 0x74,
    0x2d, 0x6c, 0x69, 0x6e, 0x6b, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x01, 0x02, 0x00, 0x36, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x02, 0x00, 0x00, 0x00, 0x01, 0x64,
];

/// The keep-alive packet we send when posing as rekordbox for the Opus Quad.
const REKORDBOX_KEEP_ALIVE_TEMPLATE: [u8; 0x36] = [
    0x51, 0x73, 0x70, 0x74, 0x31, 0x57, 0x6d, 0x4a, 0x4f, 0x4c, 0x06, 0x00, 0x72, 0x65, 0x6b, 0x6f,
    0x72, 0x64, 0x62, 0x6f, 0x78, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x01, 0x03, 0x00, 0x36, 0x17, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x04, 0x01, 0x00, 0x00, 0x04, 0x08,
];

/// The device number rekordbox normally uses, which we keep if it is free.
const REKORDBOX_DEVICE_NUMBER: u8 = 0x17;

/// Length of the packet asking the Opus Quad to send us lighting status.
const LIGHTING_REQUEST_LENGTH: usize = 296;

/// Milliseconds left in the self-assignment watch window that started at `started`.
fn remaining_watch_ms(now: u64, started: u64, watch: u64) -> u64 {
    watch.saturating_sub(now.saturating_sub(started))
}

/// Build the "rekordbox lighting hello" packet that asks the Opus Quad to send status.
fn lighting_request_packet() -> [u8; LIGHTING_REQUEST_LENGTH] {
    let mut p = [0u8; LIGHTING_REQUEST_LENGTH];
    p[..10].copy_from_slice(&util::MAGIC_HEADER);
    p[0x0a] = 0x11;
    p[0x0b..0x14].copy_from_slice(b"rekordbox");
    p[0x1f] = 0x01;
    p[0x20..0x29].copy_from_slice(&[0x01, 0x17, 0x01, 0x04, 0x17, 0x01, 0x00, 0x00, 0x00]);
    for (i, c) in "macbook pro".bytes().enumerate() {
        p[0x29 + 2 * i] = c;
    }
    p
}

/// The packet asking the Opus Quad to send the phrase analysis (PSSI) of loaded tracks.
fn pssi_request_packet() -> [u8; 0x2c] {
    let mut p = [0u8; 0x2c];
    p[..10].copy_from_slice(&util::MAGIC_HEADER);
    p[0x0a] = 0x55;
    p[0x0b..0x14].copy_from_slice(b"rekordbox");
    p[0x1f] = 0x01;
    p[0x20..0x2c].copy_from_slice(&[
        0x00, 0x17, 0x00, 0x08, 0x36, 0x00, 0x00, 0x00, 0x0a, 0x02, 0x03, 0x01,
    ]);
    p
}

/// Metadata type identifier for PSSI data in Opus Quad metadata packets.
const OPUS_METADATA_TYPE_PSSI: u8 = 10;

/// How the virtual CDJ is participating in the network.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum CompatibilityMode {
    /// A normal Pro DJ Link virtual CDJ.
    #[default]
    Standard,
    /// Posing as rekordbox to receive Opus Quad lighting data; tracks are identified
    /// by matching phrase analysis against attached metadata archives. We cannot send
    /// status, beats, or take part in tempo mastering in this mode.
    OpusLighting,
    /// Working with an Opus Quad using a Device Library Plus key: we join as a normal
    /// virtual CDJ, and track ids are looked up in the archives' `exportLibrary.db`.
    OpusDatabase,
}

impl CompatibilityMode {
    /// Whether this is one of the limited Opus Quad modes.
    pub fn is_opus(self) -> bool {
        self != CompatibilityMode::Standard
    }

    pub fn description(self) -> &'static str {
        match self {
            CompatibilityMode::Standard => "Pro DJ Link",
            CompatibilityMode::OpusLighting => "Opus Quad (rekordbox lighting)",
            CompatibilityMode::OpusDatabase => "Opus Quad (Device Library Plus)",
        }
    }
}

/// What we track to translate Opus Quad status in rekordbox lighting mode.
#[derive(Default)]
struct OpusState {
    /// The last nonzero status-flag byte seen from each raw device number.
    last_valid_flags: HashMap<u8, u8>,
    /// The raw rekordbox id last reported by each deck.
    previous_raw_ids: HashMap<u8, u32>,
    /// The USB slot whose archive holds the track loaded on each deck.
    matched_slots: HashMap<u8, u8>,
    /// The DeviceSQL id of the track loaded on each deck.
    matched_ids: HashMap<u8, u32>,
    /// PSSI data being reassembled for each deck.
    trackers: HashMap<u8, Vec<u8>>,
}

/// The sync counter to use when taking over as tempo master. The largest counter
/// comes from untrusted packets, so wrap rather than overflow.
fn next_sync_counter(largest: u32) -> u32 {
    largest.wrapping_add(1)
}

/// Add one PSSI fragment (`number` of `last`, zero-based) to a deck's tracker,
/// returning the reassembled data, minus trailing padding, once it is complete.
/// Fragment 0 starts afresh, dropping leftovers from a transfer that lost its end;
/// later fragments with no start are ignored, and runaway transfers are dropped.
fn add_pssi_fragment(
    tracker: &mut Vec<u8>,
    number: u8,
    last: u8,
    fragment: &[u8],
) -> Option<Vec<u8>> {
    const MAX_PSSI_BYTES: usize = 64 * 1024;
    if number == 0 {
        tracker.clear();
    } else if tracker.is_empty() {
        return None;
    }
    if tracker.len() + fragment.len() > MAX_PSSI_BYTES {
        tracker.clear();
        return None;
    }
    tracker.extend_from_slice(fragment);
    if number != last {
        return None;
    }
    let mut pssi = std::mem::take(tracker);
    while pssi.last() == Some(&0) {
        pssi.pop();
    }
    Some(pssi)
}

fn announcement_packet(kind: PacketType, name: &str, body: &[u8]) -> Vec<u8> {
    // Packets on the announcement port carry an extra byte before the device name.
    let mut p = Vec::with_capacity(0x20 + body.len());
    p.extend_from_slice(&util::MAGIC_HEADER);
    p.push(kind.protocol_value());
    p.push(0x00);
    let mut n = [0u8; DEVICE_NAME_LENGTH];
    let bytes = name.as_bytes();
    let len = bytes.len().min(DEVICE_NAME_LENGTH);
    n[..len].copy_from_slice(&bytes[..len]);
    p.extend_from_slice(&n);
    p.extend_from_slice(body);
    p
}

/// The status payload template (bytes after the device name) for a CDJ status packet.
const STATUS_PAYLOAD: [u8; 0xfd] = [
    0x01, //
    0x04, 0x00, 0x00, 0xf8, 0x00, 0x00, 0x01, 0x00, 0x00, 0x03, 0x01, 0x00, 0x00, 0x00, 0x00,
    0x01, //
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xa0, 0x00, 0x00, 0x00, 0x00,
    0x00, //
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, //
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, //
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x04, 0x04, 0x00, 0x00, 0x00,
    0x04, //
    0x00, 0x00, 0x00, 0x04, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x31, 0x2e, 0x34,
    0x33, //
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x00, 0x00, 0x10, 0x00,
    0x00, //
    0x80, 0x00, 0x00, 0x00, 0x7f, 0xff, 0xff, 0xff, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, //
    0x00, 0x00, 0x00, 0x00, 0x01, 0xff, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, //
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, //
    0x00, 0x10, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0f, 0x01, 0x00,
    0x00, //
    0x12, 0x34, 0x56, 0x78, 0x00, 0x00, 0x00, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00,
    0x00, //
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, //
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, //
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, //
    0x00, 0x00, 0x00, 0x15, 0x00, 0x00, 0x07, 0x61, 0x00, 0x00, 0x06, 0x2f,
];

const SYNC_CONTROL_PAYLOAD: [u8; 13] = [
    0x01, 0x00, 0x0d, 0x00, 0x08, 0x00, 0x00, 0x00, 0x0d, 0x00, 0x00, 0x00, 0x0f,
];
const FADER_START_PAYLOAD: [u8; 9] = [0x01, 0x00, 0x0d, 0x00, 0x04, 0x02, 0x02, 0x02, 0x02];
const CHANNELS_ON_AIR_PAYLOAD: [u8; 14] = [
    0x01, 0x00, 0x0d, 0x00, 0x09, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];
const CHANNELS_ON_AIR_EXTENDED_PAYLOAD: [u8; 22] = [
    0x01, 0x03, 0x0d, 0x00, 0x11, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];
const MEDIA_QUERY_PAYLOAD: [u8; 17] = [
    0x01, 0x00, 0x0d, 0x00, 0x0c, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00,
];
const YIELD_ACK_PAYLOAD: [u8; 13] = [
    0x01, 0x00, 0x0d, 0x00, 0x08, 0x00, 0x00, 0x00, 0x0d, 0x00, 0x00, 0x00, 0x01,
];
const MASTER_HANDOFF_REQUEST_PAYLOAD: [u8; 9] =
    [0x01, 0x00, 0x0d, 0x00, 0x04, 0x00, 0x00, 0x00, 0x0d];
const LOAD_TRACK_PAYLOAD: [u8; 0x39] = {
    let mut p = [0u8; 0x39];
    p[0] = 0x01;
    p[2] = 0x0d;
    p[4] = 0x34;
    p[5] = 0x0d;
    p[0x14] = 0x32;
    p
};

/// Tunable behavior of the virtual CDJ.
#[derive(Debug, Clone)]
pub struct VirtualCdjSettings {
    /// The name we announce (at most 20 bytes).
    pub device_name: String,
    /// The device number to claim; 0 means pick one automatically.
    pub device_number: u8,
    /// When choosing automatically, act like a real player: take a free player number
    /// (1-4, highest first) so we can send status, or 7 and above when all four are in
    /// use (never 5 or 6, which CDJ-3000s use on six-channel mixers). See
    /// [`crate::player_number`] for how we make way for real players.
    pub use_standard_player_number: bool,
    /// Send status packets whenever we hold a player number (1-4) in standard mode,
    /// so we can become tempo master and take part in sync.
    pub send_status: bool,
    /// With `use_standard_player_number` and an automatic number above 4: how long a
    /// player number must stay free before we move into it.
    pub standard_number_wait: Duration,
    /// Milliseconds between keep-alive announcements (200-2000).
    pub announce_interval_ms: u64,
    /// Milliseconds between status packets when sending status (20-2000).
    pub status_interval_ms: u64,
    /// Smallest tempo change worth reporting.
    pub tempo_epsilon: f64,
    /// How long to wait for any device to appear before giving up on `start`.
    pub device_wait: Duration,
    /// Delay between device-number claim packets (300ms on real networks).
    pub claim_interval: Duration,
    /// How long after seeing the first device to wait before self-assigning a number.
    pub self_assignment_watch_period: Duration,
}

impl Default for VirtualCdjSettings {
    fn default() -> Self {
        VirtualCdjSettings {
            device_name: "beat-link".into(),
            device_number: 0,
            use_standard_player_number: false,
            send_status: false,
            standard_number_wait: Duration::from_secs(60),
            announce_interval_ms: 1500,
            status_interval_ms: 200,
            tempo_epsilon: 0.0001,
            device_wait: Duration::from_secs(100),
            claim_interval: Duration::from_millis(300),
            self_assignment_watch_period: Duration::from_millis(4000),
        }
    }
}

/// Errors starting the virtual CDJ or sending commands.
#[derive(Debug, thiserror::Error)]
pub enum VirtualCdjError {
    #[error("no DJ Link devices found")]
    NoDevices,
    #[error("unable to find a network interface on the same network as {0}")]
    NoMatchingInterface(Ipv4Addr),
    #[error("unable to claim a device number")]
    ClaimFailed,
    #[error("the virtual CDJ is not running")]
    NotRunning,
    #[error("device {0} not found on network")]
    DeviceNotFound(u8),
    #[error("{0}")]
    IllegalState(String),
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
}

struct Runtime {
    socket: Arc<UdpSocket>,
    interface: InterfaceAddress,
    matching_interfaces: Vec<String>,
}

/// Why we are changing device number while online.
#[derive(Debug, Clone, Copy)]
enum NumberChange {
    /// Another device wants the player number we are using.
    Yield { to: Ipv4Addr, number: u8 },
    /// A player number has been free for a while and we are using a higher one.
    MoveTo(u8),
}

struct BeatSender {
    running: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

impl BeatSender {
    const BEAT_THRESHOLD: f64 = 10.0;
    const SLEEP_THRESHOLD: f64 = 5.0;

    fn start(vcdj: Weak<VirtualCdj>) -> BeatSender {
        let running = Arc::new(AtomicBool::new(true));
        let flag = running.clone();
        let thread = thread::Builder::new()
            .name("beat-link VirtualCdj beat sender".into())
            .spawn(move || {
                let mut last_beat_sent: Option<i64> = None;
                while flag.load(Ordering::SeqCst) {
                    let Some(v) = vcdj.upgrade() else { break };
                    let snapshot = v.metronome.snapshot();
                    if let Some(last) = last_beat_sent {
                        if snapshot.beat_phase() > 0.5 || snapshot.beat() != last {
                            last_beat_sent = None;
                        }
                    }
                    let current_due = snapshot.time_of_beat(snapshot.beat());
                    let next_due = snapshot.time_of_beat(snapshot.beat() + 1);
                    let distance_into_current = snapshot.instant() - current_due;
                    if distance_into_current < Self::BEAT_THRESHOLD
                        && last_beat_sent != Some(snapshot.beat())
                    {
                        last_beat_sent = Some(v.send_beat_snapshot(&snapshot));
                    }
                    drop(v);
                    let sleep_ms = next_due - metronome::now_ms();
                    if sleep_ms > Self::SLEEP_THRESHOLD {
                        thread::park_timeout(Duration::from_secs_f64(
                            (sleep_ms - Self::SLEEP_THRESHOLD) / 1000.0,
                        ));
                    } else if sleep_ms > 0.0 {
                        let target = Instant::now() + Duration::from_secs_f64(sleep_ms / 1000.0);
                        while Instant::now() < target {
                            std::hint::spin_loop();
                        }
                    }
                }
            })
            .expect("spawn beat sender");
        BeatSender { running, thread }
    }

    fn timeline_changed(&self) {
        self.thread.thread().unpark();
    }

    /// Stop the thread (dropping does the work).
    fn shut_down(self) {}
}

impl Drop for BeatSender {
    // Also covers a sender replaced without an explicit shut_down, which would
    // otherwise keep sending beats forever.
    fn drop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        self.thread.thread().unpark();
    }
}

/// The virtual CDJ.
pub struct VirtualCdj {
    me: Weak<VirtualCdj>,
    device_finder: Arc<DeviceFinder>,
    beat_finder: Arc<BeatFinder>,
    settings: Mutex<VirtualCdjSettings>,
    runtime: RwLock<Option<Runtime>>,
    running: AtomicBool,
    transitioning: AtomicBool,
    keep_alive: Mutex<[u8; 0x36]>,
    updates: RwLock<HashMap<DeviceReference, DeviceUpdate>>,
    tempo_master: RwLock<Option<DeviceUpdate>>,
    master_tempo: Mutex<f64>,
    claiming_number: AtomicU8,
    claim_rejected: AtomicBool,
    mixer_assigned: AtomicU8,
    /// Set while we give up our number and claim another without leaving the network.
    renumbering: AtomicBool,
    /// Counts starts, so background work from an earlier session can tell it is stale.
    session: AtomicU32,
    /// Numbers we recently gave up to other devices.
    yielded: Mutex<YieldedNumbers>,
    sending_status: Mutex<Option<Arc<AtomicBool>>>,
    metronome: Metronome,
    where_stopped: Mutex<Snapshot>,
    playing: AtomicBool,
    master: AtomicBool,
    synced: AtomicBool,
    on_air: AtomicBool,
    following_master: AtomicBool,
    sync_counter: AtomicU32,
    largest_sync_counter: AtomicU32,
    next_master: AtomicU8,
    master_yielded_from: AtomicU8,
    requesting_master_role_from: AtomicU8,
    packet_counter: AtomicU32,
    beat_sender: Mutex<Option<BeatSender>>,
    archives: Arc<MetadataArchives>,
    mode: Mutex<CompatibilityMode>,
    saved_keep_alive: Mutex<Option<[u8; 0x36]>>,
    lighting_request: Mutex<[u8; LIGHTING_REQUEST_LENGTH]>,
    opus: Mutex<OpusState>,
    /// The WAVEFORM COLOR of the media players load tracks from.
    media_settings: MediaSettings,
    /// Every status update received from a device.
    pub update: ListenerSet<DeviceUpdate>,
    /// The tempo master changed (`None` when there is no master, or we became master).
    pub master_changed: ListenerSet<Option<DeviceUpdate>>,
    /// The master tempo changed.
    pub tempo_changed: ListenerSet<f64>,
    /// A beat was received from the tempo master.
    pub master_beat: ListenerSet<Arc<Beat>>,
    /// Lifecycle: `true` on start, `false` on stop.
    pub lifecycle: ListenerSet<bool>,
    /// Called with every packet received on the status (update) port.
    pub raw_packet: ListenerSet<network::RawPacket>,
}

impl VirtualCdj {
    /// Create the virtual CDJ and wire it to the finders it depends on.
    pub fn new(device_finder: Arc<DeviceFinder>, beat_finder: Arc<BeatFinder>) -> Arc<Self> {
        let metronome = Metronome::new();
        let stopped = metronome.snapshot_at(metronome.start_time());
        let vcdj = Arc::new_cyclic(|me| VirtualCdj {
            me: me.clone(),
            device_finder: device_finder.clone(),
            beat_finder: beat_finder.clone(),
            settings: Mutex::new(VirtualCdjSettings::default()),
            runtime: RwLock::new(None),
            running: AtomicBool::new(false),
            transitioning: AtomicBool::new(false),
            keep_alive: Mutex::new(KEEP_ALIVE_TEMPLATE),
            updates: RwLock::new(HashMap::new()),
            tempo_master: RwLock::new(None),
            master_tempo: Mutex::new(0.0),
            claiming_number: AtomicU8::new(0),
            claim_rejected: AtomicBool::new(false),
            mixer_assigned: AtomicU8::new(0),
            renumbering: AtomicBool::new(false),
            session: AtomicU32::new(0),
            yielded: Mutex::new(YieldedNumbers::default()),
            sending_status: Mutex::new(None),
            metronome,
            where_stopped: Mutex::new(stopped),
            playing: AtomicBool::new(false),
            master: AtomicBool::new(false),
            synced: AtomicBool::new(false),
            on_air: AtomicBool::new(false),
            following_master: AtomicBool::new(false),
            sync_counter: AtomicU32::new(1),
            largest_sync_counter: AtomicU32::new(1),
            next_master: AtomicU8::new(0xff),
            master_yielded_from: AtomicU8::new(0),
            requesting_master_role_from: AtomicU8::new(0),
            packet_counter: AtomicU32::new(0),
            beat_sender: Mutex::new(None),
            archives: Arc::new(MetadataArchives::new()),
            mode: Mutex::new(CompatibilityMode::Standard),
            saved_keep_alive: Mutex::new(None),
            lighting_request: Mutex::new(lighting_request_packet()),
            opus: Mutex::new(OpusState::default()),
            media_settings: MediaSettings::new(),
            update: ListenerSet::new(),
            master_changed: ListenerSet::new(),
            tempo_changed: ListenerSet::new(),
            master_beat: ListenerSet::new(),
            lifecycle: ListenerSet::new(),
            raw_packet: ListenerSet::new(),
        });
        vcdj.set_device_name("beat-link");
        vcdj.wire_listeners();
        vcdj
    }

    fn wire_listeners(&self) {
        let w = self.me.clone();
        self.device_finder
            .special_announcement
            .add(move |s: &SpecialAnnouncement| {
                if let Some(v) = w.upgrade() {
                    v.handle_special_announcement(s);
                }
            });
        let w = self.me.clone();
        self.device_finder
            .keep_alive
            .add(move |a: &DeviceAnnouncement| {
                if let Some(v) = w.upgrade() {
                    if v.is_running()
                        && v.mode() != CompatibilityMode::OpusLighting
                        && a.number == v.device_number()
                    {
                        v.defend_or_yield(a.address, a.number);
                    }
                }
            });
        let w = self.me.clone();
        self.device_finder
            .device_lost
            .add(move |a: &DeviceAnnouncement| {
                if let Some(v) = w.upgrade() {
                    v.forget_device(a.address, a.number);
                }
            });
        let w = self.me.clone();
        self.device_finder.lifecycle.add(move |started| {
            if !*started {
                if let Some(v) = w.upgrade() {
                    if v.is_running() {
                        log::info!("VirtualCdj stopping because DeviceFinder has stopped.");
                        v.stop();
                    }
                }
            }
        });
        let w = self.me.clone();
        self.beat_finder.set_enricher(move |beat: &mut Beat| {
            if let Some(v) = w.upgrade() {
                if v.is_running() {
                    beat.tempo_master = v
                        .tempo_master()
                        .map(|m| {
                            m.address() == beat.header.address
                                && m.device_number() == beat.device_number()
                        })
                        .unwrap_or(false);
                    if let Some(status) = v.latest_status_for_number(beat.device_number()) {
                        beat.synced = status.is_synced();
                        beat.bar_meaningful = status.is_beat_within_bar_meaningful();
                    }
                }
            }
        });
        let w = self.me.clone();
        self.beat_finder.beat_internal.add(move |beat| {
            if let Some(v) = w.upgrade() {
                v.process_beat(beat);
            }
        });
        let w = self.me.clone();
        self.beat_finder.on_air.add(move |channels| {
            if let Some(v) = w.upgrade() {
                v.set_on_air(channels.contains(&v.device_number()));
            }
        });
        let w = self.me.clone();
        self.beat_finder.fader_start.add(move |cmd| {
            if let Some(v) = w.upgrade() {
                let n = v.device_number();
                if cmd.start.contains(&n) {
                    v.set_playing(true);
                } else if cmd.stop.contains(&n) {
                    v.set_playing(false);
                }
            }
        });
        let w = self.me.clone();
        self.beat_finder.sync.add(move |cmd| {
            if let Some(v) = w.upgrade() {
                match cmd {
                    SyncCommand::SyncOn => v.set_synced(true),
                    SyncCommand::SyncOff => v.set_synced(false),
                    SyncCommand::BecomeMaster => {
                        if v.is_sending_status() {
                            let w2 = v.me.clone();
                            thread::spawn(move || {
                                if let Some(v) = w2.upgrade() {
                                    if let Err(e) = v.become_tempo_master() {
                                        log::error!("Problem becoming tempo master in response to sync command: {e}");
                                    }
                                }
                            });
                        } else {
                            log::warn!("Ignoring sync command to become tempo master, since we are not sending status.");
                        }
                    }
                }
            }
        });
        let w = self.me.clone();
        self.beat_finder.master_handoff.add(move |h| {
            if let Some(v) = w.upgrade() {
                v.handle_master_handoff(*h);
            }
        });
    }

    // ------------------------------------------------------------------ configuration

    /// Replace the settings (only effective for the parts that matter before `start`).
    pub fn configure(&self, settings: VirtualCdjSettings) {
        self.set_device_name(&settings.device_name);
        if !self.is_running() {
            self.keep_alive.lock()[DEVICE_NUMBER_OFFSET] = settings.device_number;
        }
        *self.settings.lock() = settings;
    }

    pub fn settings(&self) -> VirtualCdjSettings {
        self.settings.lock().clone()
    }

    /// Set the name we announce ourselves with.
    pub fn set_device_name(&self, name: &str) {
        let bytes = name.as_bytes();
        let len = bytes.len().min(DEVICE_NAME_LENGTH);
        let mut ka = self.keep_alive.lock();
        ka[DEVICE_NAME_OFFSET..DEVICE_NAME_OFFSET + DEVICE_NAME_LENGTH].fill(0);
        ka[DEVICE_NAME_OFFSET..DEVICE_NAME_OFFSET + len].copy_from_slice(&bytes[..len]);
        self.settings.lock().device_name = String::from_utf8_lossy(&bytes[..len]).into_owned();
    }

    pub fn device_name(&self) -> String {
        util::read_name(
            &self.keep_alive.lock()[..],
            DEVICE_NAME_OFFSET,
            DEVICE_NAME_LENGTH,
        )
    }

    /// The device number we are using (0 when not yet assigned).
    pub fn device_number(&self) -> u8 {
        self.keep_alive.lock()[DEVICE_NUMBER_OFFSET]
    }

    /// Choose the device number to claim on the next start (0 for automatic).
    pub fn set_device_number(&self, number: u8) -> Result<(), VirtualCdjError> {
        if self.is_running() {
            return Err(VirtualCdjError::IllegalState(
                "Can't change device number once started.".into(),
            ));
        }
        self.keep_alive.lock()[DEVICE_NUMBER_OFFSET] = number;
        self.settings.lock().device_number = number;
        Ok(())
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst) && !self.transitioning.load(Ordering::SeqCst)
    }

    /// The metadata archives used to identify and describe tracks played on an Opus Quad.
    pub fn archives(&self) -> Arc<MetadataArchives> {
        self.archives.clone()
    }

    /// How we joined the network (only meaningful while running).
    pub fn mode(&self) -> CompatibilityMode {
        *self.mode.lock()
    }

    /// Whether we are in one of the limited Opus Quad modes.
    pub fn in_opus_quad_compatibility_mode(&self) -> bool {
        self.mode().is_opus()
    }

    /// The local address we are using on the DJ Link network.
    pub fn local_address(&self) -> Option<Ipv4Addr> {
        self.runtime.read().as_ref().map(|r| r.interface.address)
    }

    /// The broadcast address of the DJ Link network.
    pub fn broadcast_address(&self) -> Option<Ipv4Addr> {
        self.runtime.read().as_ref().map(|r| r.interface.broadcast)
    }

    /// The DJ Link interface we are using.
    pub fn interface(&self) -> Option<InterfaceAddress> {
        self.runtime.read().as_ref().map(|r| r.interface.clone())
    }

    /// Send a packet from our status port (50002), as replies to players are sent.
    pub fn send_from_update_port(&self, packet: &[u8], dest: SocketAddrV4) -> io::Result<()> {
        let rt = self.runtime.read();
        let rt = rt
            .as_ref()
            .ok_or_else(|| io::Error::other("Virtual CDJ is not running"))?;
        rt.socket.send_to(packet, dest)?;
        Ok(())
    }

    /// Names of the interfaces that are on the DJ Link network (more than one is trouble).
    pub fn matching_interfaces(&self) -> Vec<String> {
        self.runtime
            .read()
            .as_ref()
            .map(|r| r.matching_interfaces.clone())
            .unwrap_or_default()
    }

    // ------------------------------------------------------------------ lifecycle

    /// Join the network: wait for a device, find the right interface, claim a device
    /// number, and start announcing ourselves. Blocks while claiming.
    pub fn start(&self) -> Result<(), VirtualCdjError> {
        if self.running.load(Ordering::SeqCst) {
            return Ok(());
        }
        self.transitioning.store(true, Ordering::SeqCst);
        let result = self.start_internal();
        self.transitioning.store(false, Ordering::SeqCst);
        if result.is_ok() {
            self.start_status_if_wanted();
            self.watch_for_free_player_numbers();
            self.lifecycle.deliver(&true);
        }
        result
    }

    fn start_internal(&self) -> Result<(), VirtualCdjError> {
        let me = self.me.upgrade().ok_or(VirtualCdjError::NotRunning)?;
        self.session.fetch_add(1, Ordering::SeqCst);
        // A number change from the previous session stops as soon as it finds the
        // network gone; let it finish before we start claiming.
        let deadline = Instant::now() + Duration::from_secs(2);
        while self.renumbering.load(Ordering::SeqCst) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        self.renumbering.store(false, Ordering::SeqCst);
        // Nothing from a previous session may leak into this one.
        self.updates.write().clear();
        self.set_tempo_master(None);
        self.device_finder.start()?;
        let settings = self.settings();
        let deadline = Instant::now() + settings.device_wait;
        while self.device_finder.current_devices().is_empty() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(100));
        }
        let devices = self.device_finder.current_devices();
        if devices.is_empty() {
            log::warn!("No DJ Link devices found, giving up");
            return Err(VirtualCdjError::NoDevices);
        }
        let (interface, matching) = match &self.device_finder.config().forced_interface {
            Some(forced) => (forced.clone(), vec![forced.interface_name.clone()]),
            None => self.choose_interface(&devices)?,
        };
        log::info!(
            "Using interface {} with address {}",
            interface.interface_name,
            interface.address
        );
        let mode = if devices.iter().any(|d| d.is_opus_quad()) {
            if self.archives.using_device_library_plus() {
                log::info!("Found an Opus Quad and have a Device Library Plus key: joining in Opus Quad Device Library Plus mode.");
                CompatibilityMode::OpusDatabase
            } else {
                log::info!("Found an Opus Quad: joining in rekordbox lighting mode.");
                CompatibilityMode::OpusLighting
            }
        } else {
            CompatibilityMode::Standard
        };
        *self.mode.lock() = mode;
        *self.opus.lock() = OpusState::default();
        if mode == CompatibilityMode::OpusLighting {
            let mut ka = self.keep_alive.lock();
            *self.saved_keep_alive.lock() = Some(*ka);
            *ka = REKORDBOX_KEEP_ALIVE_TEMPLATE;
            let mut lr = self.lighting_request.lock();
            *lr = lighting_request_packet();
            lr[MAC_ADDRESS_OFFSET..MAC_ADDRESS_OFFSET + 6]
                .copy_from_slice(&interface.announced_hardware_address());
            lr[IP_ADDRESS_OFFSET..IP_ADDRESS_OFFSET + 4]
                .copy_from_slice(&interface.address.octets());
        }
        {
            let mut ka = self.keep_alive.lock();
            ka[MAC_ADDRESS_OFFSET..MAC_ADDRESS_OFFSET + 6]
                .copy_from_slice(&interface.announced_hardware_address());
            ka[IP_ADDRESS_OFFSET..IP_ADDRESS_OFFSET + 4]
                .copy_from_slice(&interface.address.octets());
        }
        let socket = match network::bind_udp(SocketAddrV4::new(
            interface.address,
            self.device_finder.config().ports.update,
        )) {
            Ok(socket) => Arc::new(socket),
            Err(e) => {
                // Undo the lighting-mode keep-alive, or the next start would pose
                // as rekordbox and request its device number.
                self.restore_keep_alive();
                *self.mode.lock() = CompatibilityMode::Standard;
                return Err(e.into());
            }
        };
        // Make sure our broadcasts leave through the DJ Link interface even when other
        // interfaces share its subnet (as every link-local interface does).
        if let Err(e) = network::pin_to_interface(&socket, &interface) {
            log::warn!(
                "Unable to pin the virtual CDJ socket to {}: {e}",
                interface.interface_name
            );
        }
        if let Err(e) = network::enable_arrival_time(&socket) {
            log::warn!("Unable to learn when status packets arrive: {e}");
        }
        self.device_finder
            .set_preferred_interface(interface.resolved_index());
        self.device_finder.add_ignored_address(interface.address);
        if mode == CompatibilityMode::OpusLighting {
            // Our own broadcasts come back to us from the broadcast address.
            self.device_finder.add_ignored_address(interface.broadcast);
        }
        *self.runtime.write() = Some(Runtime {
            socket: socket.clone(),
            interface: interface.clone(),
            matching_interfaces: matching,
        });
        self.running.store(true, Ordering::SeqCst);

        let claimed = match mode {
            CompatibilityMode::OpusLighting => self.self_assign_rekordbox_number(),
            _ => self.claim_device_number(HashSet::new()),
        };
        if !claimed {
            log::warn!("Unable to allocate a device number for the Virtual CDJ, giving up.");
            self.device_finder.set_preferred_interface(None);
            self.device_finder.remove_ignored_address(interface.address);
            if mode == CompatibilityMode::OpusLighting {
                self.device_finder
                    .remove_ignored_address(interface.broadcast);
            }
            *self.runtime.write() = None;
            self.running.store(false, Ordering::SeqCst);
            self.restore_keep_alive();
            *self.mode.lock() = CompatibilityMode::Standard;
            return Err(VirtualCdjError::ClaimFailed);
        }
        log::info!(
            "Virtual CDJ using device number {} in {} mode",
            self.device_number(),
            mode.description()
        );
        self.archives.set_active(mode.is_opus());

        // Status receiver.
        let w = Arc::downgrade(&me);
        let rsock = socket.clone();
        thread::Builder::new().name("beat-link VirtualCdj status receiver".into()).spawn(move || {
            network::prioritize_receiver_thread();
            let mut buffer = [0u8; network::MAX_PACKET_SIZE];
            loop {
                let Some(v) = w.upgrade() else { break };
                if !v.owns_socket(&rsock) {
                    break;
                }
                match network::recv_arrival(&rsock, &mut buffer) {
                    Ok(network::Arrival { len, from, time, .. }) => {
                        // We may have been stopped (or restarted) while blocked in recv.
                        if !v.owns_socket(&rsock) {
                            break;
                        }
                        if let Some(addr) = network::ipv4_of(&from) {
                            if !v.raw_packet.is_empty() {
                                v.raw_packet.deliver(&network::RawPacket {
                                    port: util::UPDATE_PORT,
                                    address: addr,
                                    interface: v.device_finder.preferred_interface(),
                                    bytes: buffer[..len].to_vec(),
                                });
                            }
                            if Some(addr) != v.local_address() {
                                if let Some(mut update) = v.build_update(&buffer[..len], addr) {
                                    if let Some(t) = time {
                                        update.set_timestamp(t);
                                    }
                                    v.process_update(update);
                                }
                            }
                        }
                    }
                    Err(e) if network::is_timeout(&e) => {}
                    Err(e) => {
                        if v.is_running() {
                            log::warn!("Problem reading status socket, flushing devices and stopping: {e}");
                            v.device_finder.flush();
                            v.stop();
                        }
                        break;
                    }
                }
            }
        })?;

        // Keep-alive announcer.
        let w = Arc::downgrade(&me);
        let asock = socket;
        thread::Builder::new()
            .name("beat-link VirtualCdj announcement sender".into())
            .spawn(move || loop {
                let Some(v) = w.upgrade() else { break };
                if !v.running.load(Ordering::SeqCst) || !v.is_same_socket(&asock) {
                    break;
                }
                let packet = *v.keep_alive.lock();
                let interval = v.settings.lock().announce_interval_ms;
                let dest = v.broadcast_address().unwrap_or(Ipv4Addr::BROADCAST);
                let port = v.device_finder.config().ports.announcement;
                let lighting = (v.mode() == CompatibilityMode::OpusLighting).then(|| {
                    (
                        *v.lighting_request.lock(),
                        v.device_finder.config().ports.update,
                    )
                });
                // While changing number we are not announcing any number at all.
                let paused = v.renumbering.load(Ordering::SeqCst);
                drop(v);
                if !paused {
                    if let Err(e) = asock.send_to(&packet, SocketAddrV4::new(dest, port)) {
                        log::warn!("Unable to send announcement packet: {e}");
                    }
                }
                if let Some((request, update_port)) = lighting {
                    if let Err(e) = asock.send_to(&request, SocketAddrV4::new(dest, update_port)) {
                        log::warn!("Unable to send rekordbox lighting request packet: {e}");
                    }
                }
                thread::sleep(Duration::from_millis(interval));
            })?;
        Ok(())
    }

    /// Pick the local interface that is really on the DJ Link network, preferring the
    /// one the devices are heard on over a mere subnet match.
    fn choose_interface(
        &self,
        devices: &[DeviceAnnouncement],
    ) -> Result<(InterfaceAddress, Vec<String>), VirtualCdjError> {
        let addresses: Vec<Ipv4Addr> = devices.iter().map(|d| d.address).collect();
        let heard = self.device_finder.devices_heard_per_interface();
        let Some(choice) =
            network::choose_interface(&network::interface_addresses(), &addresses, &heard)
        else {
            log::warn!(
                "Unable to find network interface to communicate with {:?}, giving up.",
                devices[0]
            );
            for line in network::describe_interfaces() {
                log::warn!("  {line}");
            }
            return Err(VirtualCdjError::NoMatchingInterface(addresses[0]));
        };
        if !choice.ignored.is_empty() {
            log::info!(
                "Not using {:?}: they share the DJ Link subnet, but no DJ Link packets arrive on them.",
                choice.ignored
            );
        }
        if choice.receiving.len() > 1 {
            log::warn!(
                "DJ Link packets arrive on multiple network interfaces ({:?}); using {} and ignoring duplicate copies from the others.",
                choice.receiving,
                choice.chosen.interface_name
            );
        }
        Ok((choice.chosen, choice.receiving))
    }

    fn is_same_socket(&self, s: &Arc<UdpSocket>) -> bool {
        self.runtime
            .read()
            .as_ref()
            .map(|r| Arc::ptr_eq(&r.socket, s))
            .unwrap_or(false)
    }

    /// Whether a receiver reading `s` belongs to the current, running session.
    fn owns_socket(&self, s: &Arc<UdpSocket>) -> bool {
        self.running.load(Ordering::SeqCst) && self.is_same_socket(s)
    }

    /// Leave the network.
    pub fn stop(&self) {
        if !self.running.load(Ordering::SeqCst) {
            return;
        }
        self.transitioning.store(true, Ordering::SeqCst);
        let _ = self.set_sending_status(false);
        let mode = self.mode();
        if let Some(rt) = self.runtime.write().take() {
            self.device_finder.set_preferred_interface(None);
            self.device_finder
                .remove_ignored_address(rt.interface.address);
            if mode == CompatibilityMode::OpusLighting {
                self.device_finder
                    .remove_ignored_address(rt.interface.broadcast);
            }
        }
        self.running.store(false, Ordering::SeqCst);
        // Cleared after giving up the socket, so an update the receiver was already
        // processing cannot put stale state back.
        self.updates.write().clear();
        self.set_tempo_master(None);
        self.archives.set_active(false);
        self.restore_keep_alive();
        *self.mode.lock() = CompatibilityMode::Standard;
        *self.opus.lock() = OpusState::default();
        self.media_settings.clear();
        let configured = self.settings.lock().device_number;
        self.keep_alive.lock()[DEVICE_NUMBER_OFFSET] = configured;
        self.transitioning.store(false, Ordering::SeqCst);
        self.lifecycle.deliver(&false);
    }

    // ------------------------------------------------------------------ device number claiming

    fn send_announcement_port(&self, packet: &[u8], dest: Ipv4Addr) -> io::Result<()> {
        let rt = self.runtime.read();
        let rt = rt.as_ref().ok_or_else(|| io::Error::other("not running"))?;
        rt.socket.send_to(
            packet,
            SocketAddrV4::new(dest, self.device_finder.config().ports.announcement),
        )?;
        Ok(())
    }

    /// Pick a device number to claim, skipping the numbers in `tried` (claims that
    /// another device rejected). See [`player_number::self_assignment_order`].
    fn self_assign_device_number(&self, tried: &HashSet<u8>) -> bool {
        let settings = self.settings();
        let watch = settings.self_assignment_watch_period.as_millis() as u64;
        loop {
            let now = crate::clock::current_time_millis();
            let started = self.device_finder.first_device_time().unwrap_or(now);
            let remaining = remaining_watch_ms(now, started, watch);
            if remaining == 0 {
                break;
            }
            thread::sleep(Duration::from_millis(remaining));
        }
        let want_player_number =
            settings.use_standard_player_number && self.mode() == CompatibilityMode::Standard;
        let mut unavailable = self.numbers_in_use();
        unavailable.extend(tried);
        match player_number::choose_device_number(want_player_number, &unavailable) {
            Some(candidate) => {
                self.claiming_number.store(candidate, Ordering::SeqCst);
                if want_player_number && !player_number::is_standard_player_number(candidate) {
                    log::info!("Players 1-4 are all in use, so trying device number {candidate} until one is free.");
                }
                true
            }
            None => {
                log::warn!("Found no unused device numbers, giving up.");
                false
            }
        }
    }

    /// Numbers we should not claim: those other devices are using, and those we
    /// recently gave up to a player that wanted them.
    fn numbers_in_use(&self) -> HashSet<u8> {
        let mut used: HashSet<u8> = self
            .device_finder
            .current_devices()
            .iter()
            .map(|d| d.number)
            .collect();
        used.extend(self.yielded.lock().held(Instant::now()));
        used
    }

    /// Put back our normal keep-alive packet after posing as rekordbox.
    fn restore_keep_alive(&self) {
        if let Some(saved) = self.saved_keep_alive.lock().take() {
            *self.keep_alive.lock() = saved;
        }
    }

    /// Pick the device number to use when posing as rekordbox: there is no claim
    /// protocol, we just use 0x17 unless something else is using it.
    fn self_assign_rekordbox_number(&self) -> bool {
        let watch = self.settings().self_assignment_watch_period.as_millis() as u64;
        let now = crate::clock::current_time_millis();
        let started = self.device_finder.first_device_time().unwrap_or(now);
        let remaining = remaining_watch_ms(now, started, watch);
        if remaining > 0 {
            thread::sleep(Duration::from_millis(remaining));
        }
        let used: HashSet<u8> = self
            .device_finder
            .current_devices()
            .iter()
            .map(|d| d.number)
            .collect();
        let current = self.keep_alive.lock()[DEVICE_NUMBER_OFFSET];
        let preferred = if current == 0 {
            REKORDBOX_DEVICE_NUMBER
        } else {
            current
        };
        let chosen = if used.contains(&preferred) {
            (0x13..0x28).find(|n| !used.contains(n))
        } else {
            Some(preferred)
        };
        match chosen {
            Some(n) => {
                self.keep_alive.lock()[DEVICE_NUMBER_OFFSET] = n;
                true
            }
            None => {
                log::warn!("Found no unused device numbers between 0x13 and 0x27, giving up.");
                false
            }
        }
    }

    /// Claim a device number: the configured one, or (when that is 0) one we choose,
    /// never choosing a number in `avoid`.
    fn claim_device_number(&self, avoid: HashSet<u8>) -> bool {
        let settings = self.settings();
        let name = self.device_name();
        let Some((broadcast, local, mac)) = self.runtime.read().as_ref().map(|r| {
            (
                r.interface.broadcast,
                r.interface.address,
                r.interface.announced_hardware_address(),
            )
        }) else {
            return false;
        };
        self.claim_rejected.store(false, Ordering::SeqCst);
        self.mixer_assigned.store(0, Ordering::SeqCst);
        let hello = announcement_packet(
            PacketType::DeviceHello,
            &name,
            &[0x01, 0x04, 0x00, 0x26, 0x01, 0x40],
        );
        for _ in 0..3 {
            if let Err(e) = self.send_announcement_port(&hello, broadcast) {
                log::warn!("Unable to send hello packet: {e}");
                return false;
            }
            thread::sleep(settings.claim_interval);
        }
        let requested = self.device_number();
        self.claiming_number.store(requested, Ordering::SeqCst);
        let mut tried = avoid;
        'self_assign: loop {
            if requested == 0 && !self.self_assign_device_number(&tried) {
                self.claiming_number.store(0, Ordering::SeqCst);
                return false;
            }
            // Stage 1.
            let mut stage1 = announcement_packet(
                PacketType::DeviceNumberStage1,
                &name,
                &[0x01, 0x03, 0x00, 0x2c, 0x0d, 0x01, 0, 0, 0, 0, 0, 0],
            );
            stage1[0x26..0x2c].copy_from_slice(&mac);
            for i in 1..=3u8 {
                if self.mixer_assigned.load(Ordering::SeqCst) != 0 {
                    break;
                }
                stage1[0x24] = i;
                if self.send_announcement_port(&stage1, broadcast).is_err() {
                    self.claiming_number.store(0, Ordering::SeqCst);
                    return false;
                }
                thread::sleep(settings.claim_interval);
                if self.claim_rejected.swap(false, Ordering::SeqCst) {
                    if requested == 0 {
                        tried.insert(self.claiming_number.load(Ordering::SeqCst));
                        continue 'self_assign;
                    }
                    log::warn!("Unable to use device number {requested}, another device has it.");
                    self.claiming_number.store(0, Ordering::SeqCst);
                    return false;
                }
            }
            // Stage 2.
            let mut stage2 = announcement_packet(
                PacketType::DeviceNumberStage2,
                &name,
                &[
                    0x01, 0x03, 0x00, 0x32, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x0d, 0x00, 0x01, 0x00,
                ],
            );
            stage2[0x24..0x28].copy_from_slice(&local.octets());
            stage2[0x28..0x2e].copy_from_slice(&mac);
            stage2[0x2e] = self.claiming_number.load(Ordering::SeqCst);
            stage2[0x31] = if requested == 0 { 1 } else { 2 };
            for i in 1..=3u8 {
                if self.mixer_assigned.load(Ordering::SeqCst) != 0 {
                    break;
                }
                stage2[0x2f] = i;
                if self.send_announcement_port(&stage2, broadcast).is_err() {
                    self.claiming_number.store(0, Ordering::SeqCst);
                    return false;
                }
                thread::sleep(settings.claim_interval);
                if self.claim_rejected.swap(false, Ordering::SeqCst) {
                    if requested == 0 {
                        tried.insert(self.claiming_number.load(Ordering::SeqCst));
                        continue 'self_assign;
                    }
                    log::warn!("Unable to use device number {requested}, another device has it.");
                    self.claiming_number.store(0, Ordering::SeqCst);
                    return false;
                }
            }
            let assigned = self.mixer_assigned.swap(0, Ordering::SeqCst);
            if assigned > 0 {
                self.claiming_number.store(assigned, Ordering::SeqCst);
            }
            // Stage 3.
            let mut stage3 = announcement_packet(
                PacketType::DeviceNumberStage3,
                &name,
                &[0x01, 0x03, 0x00, 0x26, 0x0d, 0x00],
            );
            stage3[0x24] = self.claiming_number.load(Ordering::SeqCst);
            for i in 1..=3u8 {
                if self.mixer_assigned.load(Ordering::SeqCst) != 0 {
                    break;
                }
                stage3[0x25] = i;
                if self.send_announcement_port(&stage3, broadcast).is_err() {
                    self.claiming_number.store(0, Ordering::SeqCst);
                    return false;
                }
                thread::sleep(settings.claim_interval);
                if self.claim_rejected.swap(false, Ordering::SeqCst) {
                    if requested == 0 {
                        tried.insert(self.claiming_number.load(Ordering::SeqCst));
                        continue 'self_assign;
                    }
                    log::warn!("Unable to use device number {requested}, another device has it.");
                    self.claiming_number.store(0, Ordering::SeqCst);
                    return false;
                }
            }
            break;
        }
        let number = self.claiming_number.swap(0, Ordering::SeqCst);
        self.keep_alive.lock()[DEVICE_NUMBER_OFFSET] = number;
        self.mixer_assigned.store(0, Ordering::SeqCst);
        number != 0
    }

    fn request_number_from_mixer(&self, mixer: Ipv4Addr) {
        let Some((local, mac)) = self.runtime.read().as_ref().map(|r| {
            (
                r.interface.address,
                r.interface.announced_hardware_address(),
            )
        }) else {
            return;
        };
        let mut packet = announcement_packet(
            PacketType::DeviceNumberStage2,
            &self.device_name(),
            &[
                0x01, 0x02, 0x00, 0x32, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x01, 0x00,
            ],
        );
        packet[0x0b] = 0x01;
        packet[0x24..0x28].copy_from_slice(&local.octets());
        packet[0x28..0x2e].copy_from_slice(&mac);
        packet[0x2f] = 1;
        packet[0x31] = if self.settings.lock().device_number == 0 {
            1
        } else {
            2
        };
        if let Err(e) = self.send_announcement_port(&packet, mixer) {
            log::warn!("Unable to send device number request to mixer: {e}");
        }
    }

    fn defend_device_number(&self, invader: Ipv4Addr) {
        let Some(local) = self.local_address() else {
            return;
        };
        let mut packet = announcement_packet(
            PacketType::DeviceNumberInUse,
            &self.device_name(),
            &[0x01, 0x02, 0x00, 0x29, 0, 0, 0, 0, 0],
        );
        packet[0x24] = self.device_number();
        packet[0x25..0x29].copy_from_slice(&local.octets());
        log::info!("Defending our device number against {invader}");
        if let Err(e) = self.send_announcement_port(&packet, invader) {
            log::error!("Unable to send device defense packet: {e}");
        }
    }

    /// Another device wants the number we are using. Real players come first, so we
    /// give up a player number we chose ourselves; any other number we defend.
    fn defend_or_yield(&self, other: Ipv4Addr, number: u8) {
        if self.gives_way_to_players() {
            self.change_device_number(NumberChange::Yield { to: other, number });
        } else {
            self.defend_device_number(other);
        }
    }

    /// Whether we hand our number over when another device wants it: when we chose a
    /// player number (1-4) ourselves in standard mode.
    fn gives_way_to_players(&self) -> bool {
        self.settings.lock().device_number == 0
            && self.mode() == CompatibilityMode::Standard
            && player_number::is_standard_player_number(self.device_number())
    }

    /// Whether we are giving up our device number and claiming another, which takes
    /// a few seconds. We stay on the network meanwhile but announce no number.
    pub fn is_changing_number(&self) -> bool {
        self.renumbering.load(Ordering::SeqCst)
    }

    /// Stop acting as a player and claim another device number in the background,
    /// without leaving the network. If no number can be claimed, we stop.
    fn change_device_number(&self, change: NumberChange) {
        if !self.is_running()
            || self
                .renumbering
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
        {
            return;
        }
        let old = self.device_number();
        let avoid: HashSet<u8> = match change {
            NumberChange::Yield { to, number } => {
                log::info!("The device at {to} wants device number {number}, so we are giving it up and choosing another.");
                self.yielded.lock().record(number, Instant::now());
                HashSet::new()
            }
            NumberChange::MoveTo(number) => {
                log::info!("Player number {number} is free, so we are moving to it from device number {old}.");
                player_number::STANDARD_PLAYER_NUMBERS
                    .filter(|n| *n != number)
                    .collect()
            }
        };
        let _ = self.set_sending_status(false);
        self.master.store(false, Ordering::SeqCst);
        self.next_master.store(0xff, Ordering::SeqCst);
        self.keep_alive.lock()[DEVICE_NUMBER_OFFSET] = 0;
        let session = self.session.load(Ordering::SeqCst);
        let w = self.me.clone();
        let spawned = thread::Builder::new()
            .name("beat-link VirtualCdj number change".into())
            .spawn(move || {
                let Some(v) = w.upgrade() else { return };
                let claimed = v.claim_device_number(avoid);
                let still_current =
                    v.session.load(Ordering::SeqCst) == session && v.running.load(Ordering::SeqCst);
                v.renumbering.store(false, Ordering::SeqCst);
                if !still_current {
                    return;
                }
                if claimed {
                    log::info!("Virtual CDJ now using device number {}", v.device_number());
                    v.start_status_if_wanted();
                } else {
                    log::warn!("Unable to claim another device number, leaving the network.");
                    v.stop();
                }
            });
        if let Err(e) = spawned {
            log::error!("Unable to change device number, leaving the network: {e}");
            self.renumbering.store(false, Ordering::SeqCst);
            self.stop();
        }
    }

    /// Send status (act as a player) if the settings ask for it and we hold a player
    /// number in standard mode.
    fn start_status_if_wanted(&self) {
        if !self.settings.lock().send_status {
            return;
        }
        let mode = self.mode();
        if mode != CompatibilityMode::Standard {
            log::info!(
                "Not sending status packets: that is impossible in {} mode.",
                mode.description()
            );
            return;
        }
        let number = self.device_number();
        if !player_number::is_standard_player_number(number) {
            return;
        }
        match self.set_sending_status(true) {
            Ok(()) => log::info!("Acting as player {number}: sending status packets."),
            Err(e) => log::warn!("Unable to send status packets: {e}"),
        }
    }

    /// While we use a number above 4 that we chose ourselves, wait for a player number
    /// to stay free for `standard_number_wait`, then move into it.
    fn watch_for_free_player_numbers(&self) {
        let settings = self.settings();
        if !settings.use_standard_player_number
            || settings.device_number != 0
            || self.mode() != CompatibilityMode::Standard
        {
            return;
        }
        let session = self.session.load(Ordering::SeqCst);
        let w = self.me.clone();
        let spawned = thread::Builder::new()
            .name("beat-link VirtualCdj player number watch".into())
            .spawn(move || {
                let mut watch = FreeNumberWatch::default();
                loop {
                    thread::sleep(Duration::from_secs(1));
                    let Some(v) = w.upgrade() else { break };
                    if v.session.load(Ordering::SeqCst) != session
                        || !v.running.load(Ordering::SeqCst)
                    {
                        break;
                    }
                    if v.is_changing_number()
                        || player_number::is_standard_player_number(v.device_number())
                    {
                        watch.reset();
                        continue;
                    }
                    let wait = v.settings.lock().standard_number_wait;
                    if let Some(number) = watch.observe(Instant::now(), &v.numbers_in_use(), wait) {
                        watch.reset();
                        v.change_device_number(NumberChange::MoveTo(number));
                    }
                }
            });
        if let Err(e) = spawned {
            log::warn!("Unable to watch for free player numbers: {e}");
        }
    }

    fn handle_special_announcement(&self, s: &SpecialAnnouncement) {
        if self.mode() == CompatibilityMode::OpusLighting {
            return; // rekordbox does not take part in device number negotiation.
        }
        let data = &s.data;
        match s.kind {
            PacketType::DeviceNumberStage1 => {}
            PacketType::DeviceNumberStage2 => {
                if data.len() > 0x2e && self.is_running() && data[0x2e] == self.device_number() {
                    self.defend_or_yield(s.address, data[0x2e]);
                }
            }
            PacketType::DeviceNumberStage3 => {
                if data.len() > 0x24 && self.is_running() && data[0x24] == self.device_number() {
                    self.defend_or_yield(s.address, data[0x24]);
                }
            }
            PacketType::DeviceNumberWillAssign => {
                if self.claiming_number.load(Ordering::SeqCst) != 0 {
                    self.request_number_from_mixer(s.address);
                }
            }
            PacketType::DeviceNumberAssign => {
                if data.len() > 0x24 {
                    self.mixer_assigned.store(data[0x24], Ordering::SeqCst);
                }
            }
            PacketType::DeviceNumberAssignmentFinished => {
                self.mixer_assigned.store(
                    self.claiming_number.load(Ordering::SeqCst),
                    Ordering::SeqCst,
                );
            }
            PacketType::DeviceNumberInUse => {
                if data.len() <= 0x24 {
                    return;
                }
                let defended = data[0x24];
                if defended == 0 {
                    log::warn!("Ignoring unexplained attempt to defend device 0.");
                } else if defended == self.claiming_number.load(Ordering::SeqCst) {
                    log::warn!(
                        "Another device is defending device number {defended}, so we can't use it."
                    );
                    self.claim_rejected.store(true, Ordering::SeqCst);
                } else if self.is_running()
                    && defended == self.device_number()
                    && self.gives_way_to_players()
                {
                    self.change_device_number(NumberChange::Yield {
                        to: s.address,
                        number: defended,
                    });
                } else if self.is_running() && defended == self.device_number() {
                    log::warn!(
                        "Another device has claimed it owns our device number, shutting down."
                    );
                    let w = self.me.clone();
                    thread::spawn(move || {
                        if let Some(v) = w.upgrade() {
                            v.stop();
                        }
                    });
                }
            }
            other => log::debug!("Ignoring special announcement {}", other.name()),
        }
    }

    // ------------------------------------------------------------------ receiving status

    fn build_update(&self, data: &[u8], address: Ipv4Addr) -> Option<DeviceUpdate> {
        let mode = self.mode();
        match util::validate_header(data, util::UPDATE_PORT)? {
            PacketType::MixerStatus => MixerStatus::parse(data, address)
                .ok()
                .map(|m| DeviceUpdate::Mixer(Arc::new(m))),
            PacketType::CdjStatus if mode == CompatibilityMode::OpusLighting => self
                .build_lighting_status(data, address)
                .map(|s| DeviceUpdate::Cdj(Arc::new(s))),
            PacketType::CdjStatus => match CdjStatus::parse(data, address) {
                Ok(mut s) => {
                    if mode == CompatibilityMode::OpusDatabase {
                        // Only one USB is supported: the ids are Device Library Plus ids, so
                        // there is nothing to tell us which slot the track came from.
                        let source = if s.track_source_player == 0 { 0 } else { 1 };
                        let present = self.archives.has_archive(1);
                        let id = s.rekordbox_id;
                        s.apply_opus_translation(source, id, present);
                    }
                    Some(DeviceUpdate::Cdj(Arc::new(s)))
                }
                Err(e) => {
                    log::warn!("Ignoring CDJ status packet: {e}");
                    None
                }
            },
            PacketType::DeviceRekordboxLightingHelloBytes => {
                if data.len() >= CdjStatus::MINIMUM_PACKET_SIZE {
                    CdjStatus::parse(data, address)
                        .ok()
                        .map(|s| DeviceUpdate::Cdj(Arc::new(s)))
                } else {
                    log::debug!("Received Opus Quad hello bytes packet.");
                    None
                }
            }
            PacketType::OpusMetadata => {
                self.handle_opus_metadata(data);
                None
            }
            PacketType::LoadTrackAck => {
                log::info!(
                    "Received track load acknowledgment from player {}",
                    data.get(0x21).copied().unwrap_or(0)
                );
                None
            }
            PacketType::MediaResponse => {
                log::debug!("Received media response from {address}");
                None
            }
            PacketType::DeviceSettingsResponse => {
                self.record_media_settings(data, address);
                None
            }
            other => {
                log::debug!("Ignoring {} packet sent to update port.", other.name());
                None
            }
        }
    }

    /// Process a device update as if it had arrived from the network. Public so that
    /// tests and simulated devices can feed updates in.
    /// Interpret an Opus Quad status packet received in rekordbox lighting mode.
    fn build_lighting_status(&self, data: &[u8], address: Ipv4Addr) -> Option<CdjStatus> {
        if data.len() < CdjStatus::MINIMUM_PACKET_SIZE {
            log::warn!(
                "Ignoring too-short CDJ status packet with length {}.",
                data.len()
            );
            return None;
        }
        let mut bytes = data.to_vec();
        let raw_device = bytes[0x21];
        let flags = bytes[CdjStatus::STATUS_FLAGS];
        let replayed = flags == 0;
        let mut opus = self.opus.lock();
        if replayed {
            match opus.last_valid_flags.get(&raw_device) {
                Some(f) => bytes[CdjStatus::STATUS_FLAGS] = *f,
                None => {
                    log::warn!("Unable to recover from malformed Opus Quad status packet: no valid packet yet from device {raw_device}.");
                    return None;
                }
            }
        } else {
            opus.last_valid_flags.insert(raw_device, flags);
        }
        let mut status = match CdjStatus::parse(&bytes, address) {
            Ok(s) => s,
            Err(e) => {
                log::warn!("Ignoring CDJ status packet: {e}");
                return None;
            }
        };
        status.status_flags_replayed = replayed;
        let deck = status.device_number();
        let raw_id = status.raw_rekordbox_id();
        let previous = opus.previous_raw_ids.insert(deck, raw_id).unwrap_or(0);
        let request_pssi = previous != raw_id && raw_id != 0;
        if previous != raw_id {
            opus.matched_slots.remove(&deck);
            opus.matched_ids.remove(&deck);
        }
        if status.header.is_from_opus_quad() && status.raw_track_source_byte() < 16 {
            let player = util::translate_opus_player_numbers(status.raw_track_source_byte());
            let (source, id) = if player == 0 {
                (0, status.rekordbox_id)
            } else {
                (
                    opus.matched_slots.get(&deck).copied().unwrap_or(player),
                    opus.matched_ids.get(&player).copied().unwrap_or(0),
                )
            };
            // Report whether there is an archive that could describe the track.
            let present = if source != 0 {
                self.archives.has_archive(source)
            } else {
                !self.archives.attached().is_empty()
            };
            status.apply_opus_translation(source, id, present);
        }
        drop(opus);
        if request_pssi {
            self.request_pssi();
        }
        Some(status)
    }

    /// Ask the Opus Quad to send the phrase analysis of its loaded tracks.
    fn request_pssi(&self) {
        let Some(device) = self.device_finder.current_devices().into_iter().next() else {
            return;
        };
        let port = self.device_finder.config().ports.update;
        let rt = self.runtime.read();
        if let Some(rt) = rt.as_ref() {
            if let Err(e) = rt.socket.send_to(
                &pssi_request_packet(),
                SocketAddrV4::new(device.address, port),
            ) {
                log::warn!("Cannot send PSSI request: {e}");
            }
        }
    }

    /// Reassemble PSSI data the Opus Quad sends, and match it against the archives.
    fn handle_opus_metadata(&self, data: &[u8]) {
        if data.len() < 0x34 {
            return;
        }
        let player = util::translate_opus_player_numbers(data[0x21]);
        let id_from_opus = util::bytes_to_number(data, 0x28, 4) as u32;
        if data[0x25] != OPUS_METADATA_TYPE_PSSI {
            return;
        }
        let total = data[0x33].wrapping_sub(1);
        let number = data[0x31];
        let complete = {
            let mut opus = self.opus.lock();
            let tracker = opus.trackers.entry(player).or_default();
            add_pssi_fragment(tracker, number, total, &data[0x34..])
        };
        let Some(pssi) = complete else { return };
        match self.archives.match_pssi(&pssi, id_from_opus) {
            Some((id, slot)) => {
                log::info!("Identified track on Opus Quad deck {player} as id {id} in the archive for USB {slot}");
                let mut opus = self.opus.lock();
                opus.matched_ids.insert(player, id);
                opus.matched_slots.insert(player, slot);
            }
            None => log::info!("No metadata archive has a track matching the phrase analysis from Opus Quad deck {player}"),
        }
    }

    pub fn process_update(&self, update: DeviceUpdate) {
        self.updates
            .write()
            .insert(DeviceReference::for_update(&update), update.clone());
        if let DeviceUpdate::Cdj(s) = &update {
            self.largest_sync_counter
                .fetch_max(s.sync_number(), Ordering::SeqCst);
            self.ask_media_settings(s);
        }
        if update.is_tempo_master() {
            match update.device_master_is_being_yielded_to() {
                None => {
                    if self.master.load(Ordering::SeqCst) {
                        let next = self.next_master.load(Ordering::SeqCst);
                        if next == update.device_number() {
                            self.sync_counter.store(
                                next_sync_counter(self.largest_sync_counter.load(Ordering::SeqCst)),
                                Ordering::SeqCst,
                            );
                        } else if next == 0xff {
                            log::warn!(
                                "Saw master asserted by player {} when we were not yielding it.",
                                update.device_number()
                            );
                        } else {
                            log::warn!(
                                "Expected to yield master to {next} but saw master asserted by {}",
                                update.device_number()
                            );
                        }
                    }
                    self.master.store(false, Ordering::SeqCst);
                    self.next_master.store(0xff, Ordering::SeqCst);
                    self.set_tempo_master(Some(update.clone()));
                    if update.bpm() != util::NO_BPM {
                        self.set_master_tempo(update.effective_tempo());
                    }
                }
                Some(yielding_to) => {
                    if yielding_to == self.device_number() && yielding_to != 0 {
                        let expected = self.master_yielded_from.load(Ordering::SeqCst);
                        if update.device_number() != expected {
                            if expected == 0 {
                                log::info!("Accepting unsolicited Master yield; we must be the only synced device playing.");
                            } else {
                                log::warn!("Expected player {expected} to yield master to us, but player {} did.", update.device_number());
                            }
                        }
                        self.master.store(true, Ordering::SeqCst);
                        self.master_yielded_from.store(0, Ordering::SeqCst);
                        self.set_tempo_master(None);
                        self.set_master_tempo(self.tempo());
                    }
                }
            }
        } else {
            let old = self.tempo_master.read().clone();
            if let Some(old) = old {
                if old.address() == update.address()
                    && old.device_number() == update.device_number()
                {
                    self.set_tempo_master(None);
                }
            }
        }
        self.update.deliver(&update);
    }

    fn process_beat(&self, beat: &Arc<Beat>) {
        if self.is_running() && beat.tempo_master {
            self.set_master_tempo(beat.effective_tempo());
            if self.following_master.load(Ordering::SeqCst) && !self.is_tempo_master() {
                self.metronome.set_beat_phase(0.0);
            }
            self.master_beat.deliver(beat);
        }
    }

    /// Drop what we know of a device that has left the network, so its last status
    /// (and its claim to be tempo master) does not outlive it.
    fn forget_device(&self, address: Ipv4Addr, number: u8) {
        self.updates
            .write()
            .retain(|k, _| !(k.address == address && k.number == number));
        let was_master = self
            .tempo_master()
            .is_some_and(|m| m.address() == address && m.device_number() == number);
        if was_master {
            self.set_tempo_master(None);
        }
    }

    fn set_tempo_master(&self, new_master: Option<DeviceUpdate>) {
        let changed = {
            let mut guard = self.tempo_master.write();
            let changed = match (&*guard, &new_master) {
                (None, None) => false,
                (Some(_), None) | (None, Some(_)) => true,
                (Some(o), Some(n)) => {
                    o.address() != n.address() || o.device_number() != n.device_number()
                }
            };
            *guard = new_master.clone();
            changed
        };
        if changed {
            self.master_changed.deliver(&new_master);
        }
    }

    fn set_master_tempo(&self, tempo: f64) {
        let old = std::mem::replace(&mut *self.master_tempo.lock(), tempo);
        let has_master = self.tempo_master.read().is_some();
        if has_master && (tempo - old).abs() > self.settings.lock().tempo_epsilon {
            if self.is_synced() {
                self.metronome.set_tempo(tempo);
                self.notify_beat_sender();
            }
            self.tempo_changed.deliver(&tempo);
        }
    }

    /// The current tempo master, if any (not including ourselves).
    pub fn tempo_master(&self) -> Option<DeviceUpdate> {
        self.tempo_master.read().clone()
    }

    /// The tempo of the master player (0.0 when unknown).
    pub fn master_tempo(&self) -> f64 {
        *self.master_tempo.lock()
    }

    /// The latest status from every device seen recently.
    pub fn latest_status(&self) -> Vec<DeviceUpdate> {
        let now = crate::clock::monotonic_nanos();
        let max_age = crate::device_finder::MAXIMUM_AGE_MS * 1_000_000;
        let mut result: Vec<DeviceUpdate> = self
            .updates
            .read()
            .values()
            .filter(|u| now.saturating_sub(u.timestamp()) <= max_age)
            .cloned()
            .collect();
        result.sort_by_key(|u| u.device_number());
        result
    }

    /// The latest status from a device number (the newest, should the number have
    /// moved to another address).
    pub fn latest_status_for_number(&self, number: u8) -> Option<DeviceUpdate> {
        self.updates
            .read()
            .values()
            .filter(|u| u.device_number() == number)
            .max_by_key(|u| u.timestamp())
            .cloned()
    }

    /// The latest CDJ status from a player number.
    pub fn latest_cdj_status(&self, number: u8) -> Option<Arc<CdjStatus>> {
        self.latest_status_for_number(number)
            .and_then(|u| u.as_cdj().cloned())
    }

    /// The WAVEFORM COLOR (Blue, RGB or 3-Band) a player draws its loaded track
    /// in: the one chosen in the device settings of the media the track came
    /// from. `None` until that media has told us (or, on an Opus Quad or
    /// XDJ-AZ, when the track's metadata archive has no `DEVSETTING.DAT`), and
    /// for tracks that are not on rekordbox media.
    pub fn media_waveform_style(&self, player: u8) -> Option<WaveformStyle> {
        let status = self.latest_cdj_status(player)?;
        let (owner, slot) = media_settings::media_of(&status)?;
        if self.mode().is_opus() {
            self.archives.waveform_style(owner)
        } else {
            self.media_settings.waveform_style(owner, slot)
        }
    }

    /// Ask the media holding a player's track for its device settings, when
    /// [`MediaSettings::request_due`] says it is time. Players do the same when
    /// they load a track, and draw its waveforms in the WAVEFORM COLOR it names.
    fn ask_media_settings(&self, status: &CdjStatus) {
        if !self.is_running() || self.mode() != CompatibilityMode::Standard {
            return;
        }
        let Some((owner, slot)) = self.media_settings.request_due(status, Instant::now()) else {
            return;
        };
        let Some(announcement) = self.device_finder.latest_announcement_from(owner) else {
            log::debug!(
                "Can't ask player {owner} for its media settings: it has not announced itself."
            );
            return;
        };
        let payload = media_settings::request_payload(self.device_number(), slot);
        let port = self.device_finder.config().ports.update;
        match self.assemble_and_send(
            PacketType::DeviceSettingsRequest,
            &payload,
            announcement.address,
            port,
        ) {
            Ok(()) => log::debug!(
                "Asked device {owner} for the settings of its {} media.",
                slot.java_name()
            ),
            Err(e) => log::debug!("Problem asking device {owner} for its media settings: {e}"),
        }
    }

    fn record_media_settings(&self, data: &[u8], address: Ipv4Addr) {
        let Some(response) = media_settings::parse_response(data) else {
            log::debug!("Ignoring short device settings response from {address}");
            return;
        };
        let media = self.media_settings.record(response);
        match response.waveform_style {
            Some(style) => log::info!(
                "Device {} media {media:?} uses the {} waveform color.",
                response.owner,
                style.label()
            ),
            None => log::info!(
                "Device {} media {media:?} named a waveform color we don't know.",
                response.owner
            ),
        }
    }

    /// Players whose addresses are not on our network (they will not hear us).
    pub fn find_unreachable_players(&self) -> Vec<DeviceAnnouncement> {
        let Some(iface) = self.runtime.read().as_ref().map(|r| r.interface.clone()) else {
            return vec![];
        };
        self.device_finder
            .current_devices()
            .into_iter()
            .filter(|d| !util::same_network(iface.prefix_length, iface.address, d.address))
            .collect()
    }

    // ------------------------------------------------------------------ sending commands

    fn assemble_and_send(
        &self,
        kind: PacketType,
        payload: &[u8],
        dest: Ipv4Addr,
        port: u16,
    ) -> io::Result<()> {
        let name = self.keep_alive.lock()
            [DEVICE_NAME_OFFSET..DEVICE_NAME_OFFSET + DEVICE_NAME_LENGTH]
            .to_vec();
        let packet = util::build_packet(kind, &name, payload);
        let rt = self.runtime.read();
        let rt = rt
            .as_ref()
            .ok_or_else(|| io::Error::other("Virtual CDJ is not running"))?;
        rt.socket.send_to(&packet, SocketAddrV4::new(dest, port))?;
        Ok(())
    }

    fn ensure_running(&self) -> Result<(), VirtualCdjError> {
        if self.is_running() {
            Ok(())
        } else {
            Err(VirtualCdjError::NotRunning)
        }
    }

    fn status_target(&self, number: u8) -> Result<DeviceUpdate, VirtualCdjError> {
        self.latest_status_for_number(number)
            .ok_or(VirtualCdjError::DeviceNotFound(number))
    }

    fn send_sync_control(&self, target: &DeviceUpdate, command: u8) -> Result<(), VirtualCdjError> {
        self.ensure_running()?;
        let mut payload = SYNC_CONTROL_PAYLOAD;
        payload[2] = self.device_number();
        payload[8] = self.device_number();
        payload[12] = command;
        self.assemble_and_send(
            PacketType::SyncControl,
            &payload,
            target.address(),
            self.device_finder.config().ports.beat,
        )?;
        Ok(())
    }

    /// Tell a player to turn sync mode on or off.
    pub fn send_sync_mode_command(&self, device: u8, synced: bool) -> Result<(), VirtualCdjError> {
        let target = self.status_target(device)?;
        self.send_sync_control(&target, if synced { 0x10 } else { 0x20 })
    }

    /// Tell a player to become tempo master.
    pub fn appoint_tempo_master(&self, device: u8) -> Result<(), VirtualCdjError> {
        let target = self.status_target(device)?;
        self.send_sync_control(&target, 0x01)
    }

    /// Broadcast a fader start/stop command.
    pub fn send_fader_start_command(
        &self,
        start: &BTreeSet<u8>,
        stop: &BTreeSet<u8>,
    ) -> Result<(), VirtualCdjError> {
        self.ensure_running()?;
        let mut payload = FADER_START_PAYLOAD;
        payload[2] = self.device_number();
        for i in 1..=4u8 {
            if start.contains(&i) {
                payload[i as usize + 4] = 0;
            }
            if stop.contains(&i) {
                payload[i as usize + 4] = 1;
            }
        }
        let dest = self
            .broadcast_address()
            .ok_or(VirtualCdjError::NotRunning)?;
        self.assemble_and_send(
            PacketType::FaderStartCommand,
            &payload,
            dest,
            self.device_finder.config().ports.beat,
        )?;
        Ok(())
    }

    /// Broadcast which channels are on the air (four-channel form).
    pub fn send_on_air_command(&self, on_air: &BTreeSet<u8>) -> Result<(), VirtualCdjError> {
        self.ensure_running()?;
        let mut payload = CHANNELS_ON_AIR_PAYLOAD;
        payload[2] = self.device_number();
        for i in 1..=4u8 {
            if on_air.contains(&i) {
                payload[i as usize + 4] = 1;
            }
        }
        let dest = self
            .broadcast_address()
            .ok_or(VirtualCdjError::NotRunning)?;
        self.assemble_and_send(
            PacketType::ChannelsOnAir,
            &payload,
            dest,
            self.device_finder.config().ports.beat,
        )?;
        Ok(())
    }

    /// Broadcast which channels are on the air (six-channel form used by CDJ-3000s).
    pub fn send_on_air_extended_command(
        &self,
        on_air: &BTreeSet<u8>,
    ) -> Result<(), VirtualCdjError> {
        self.ensure_running()?;
        let mut payload = CHANNELS_ON_AIR_EXTENDED_PAYLOAD;
        payload[2] = self.device_number();
        for i in 1..=4u8 {
            if on_air.contains(&i) {
                payload[i as usize + 4] = 1;
            }
        }
        for i in 5..=6u8 {
            if on_air.contains(&i) {
                payload[i as usize + 9] = 1;
            }
        }
        let dest = self
            .broadcast_address()
            .ok_or(VirtualCdjError::NotRunning)?;
        self.assemble_and_send(
            PacketType::ChannelsOnAir,
            &payload,
            dest,
            self.device_finder.config().ports.beat,
        )?;
        Ok(())
    }

    /// Ask a player what media is in a slot (the answer is logged).
    pub fn send_media_query(
        &self,
        player: u8,
        slot: TrackSourceSlot,
    ) -> Result<(), VirtualCdjError> {
        self.ensure_running()?;
        let announcement = self
            .device_finder
            .latest_announcement_from(player)
            .ok_or(VirtualCdjError::DeviceNotFound(player))?;
        let mut payload = MEDIA_QUERY_PAYLOAD;
        payload[2] = self.device_number();
        payload[5..9].copy_from_slice(
            &self
                .local_address()
                .unwrap_or(Ipv4Addr::UNSPECIFIED)
                .octets(),
        );
        payload[12] = player;
        payload[16] = slot.protocol_value();
        self.assemble_and_send(
            PacketType::MediaQuery,
            &payload,
            announcement.address,
            self.device_finder.config().ports.update,
        )?;
        Ok(())
    }

    /// Tell a player to load a track.
    pub fn send_load_track_command(
        &self,
        target_player: u8,
        rekordbox_id: u32,
        source_player: u8,
        source_slot: TrackSourceSlot,
        source_type: TrackType,
    ) -> Result<(), VirtualCdjError> {
        self.ensure_running()?;
        let target = self.status_target(target_player)?;
        let mut payload = LOAD_TRACK_PAYLOAD;
        let us = self.device_number();
        payload[0x02] = us;
        payload[0x05] = us;
        payload[0x09] = source_player;
        payload[0x0a] = source_slot.protocol_value();
        payload[0x0b] = source_type.protocol_value();
        payload[0x21] = target.device_number().wrapping_sub(1);
        if target.device_name().starts_with("XDJ-XZ") {
            payload[0x01] = 1;
            payload[0x2c] = 0x32;
            let devices = self.device_finder.current_devices();
            if let Some(n) = devices
                .iter()
                .map(|d| d.number)
                .find(|n| (0x11..0x20).contains(n))
            {
                payload[0x02] = n;
                payload[0x05] = n;
            } else if let Some(n) = devices
                .iter()
                .map(|d| d.number)
                .find(|n| (0x29..0x30).contains(n))
            {
                payload[0x02] = n;
                payload[0x05] = n;
            }
        }
        util::number_to_bytes(u64::from(rekordbox_id), &mut payload, 0x0d, 4);
        self.assemble_and_send(
            PacketType::LoadTrackCommand,
            &payload,
            target.address(),
            self.device_finder.config().ports.update,
        )?;
        Ok(())
    }

    /// Send a set of "My Settings" to a player.
    pub fn send_load_settings_command(
        &self,
        target_player: u8,
        settings: &PlayerSettings,
    ) -> Result<(), VirtualCdjError> {
        self.ensure_running()?;
        let target = self.status_target(target_player)?;
        let payload = settings.build_payload(self.device_number(), target.device_number());
        self.assemble_and_send(
            PacketType::LoadSettingsCommand,
            &payload,
            target.address(),
            self.device_finder.config().ports.update,
        )?;
        Ok(())
    }

    // ------------------------------------------------------------------ acting as a player

    /// Start or stop sending status packets (which makes us visible as a real player
    /// that can become tempo master and receive metadata for CDs and unanalyzed tracks).
    pub fn set_sending_status(&self, send: bool) -> Result<(), VirtualCdjError> {
        if send && self.mode() == CompatibilityMode::OpusLighting {
            return Err(VirtualCdjError::IllegalState(
                "Cannot send status when in Opus Quad rekordbox lighting mode.".into(),
            ));
        }
        if self.is_sending_status() == send {
            return Ok(());
        }
        if send {
            self.ensure_running()?;
            let n = self.device_number();
            if !(1..=4).contains(&n) {
                return Err(VirtualCdjError::IllegalState(
                    "Can only send status when using a standard player number, 1 through 4.".into(),
                ));
            }
            self.beat_finder.start()?;
            let still = Arc::new(AtomicBool::new(true));
            {
                // Check and set together, so racing calls cannot start two senders.
                let mut status = self.sending_status.lock();
                if status.is_some() {
                    return Ok(());
                }
                *status = Some(still.clone());
            }
            let w = self.me.clone();
            thread::Builder::new()
                .name("beat-link VirtualCdj status sender".into())
                .spawn(move || {
                    while still.load(Ordering::SeqCst) {
                        let Some(v) = w.upgrade() else { break };
                        v.send_status();
                        let interval = v.settings.lock().status_interval_ms;
                        drop(v);
                        thread::sleep(Duration::from_millis(interval));
                    }
                })?;
            if self.is_synced() {
                self.following_master.store(true, Ordering::SeqCst);
            }
            self.start_beat_sender_if_needed();
        } else {
            self.following_master.store(false, Ordering::SeqCst);
            if let Some(flag) = self.sending_status.lock().take() {
                flag.store(false, Ordering::SeqCst);
            }
            if let Some(sender) = self.beat_sender.lock().take() {
                sender.shut_down();
            }
        }
        Ok(())
    }

    pub fn is_sending_status(&self) -> bool {
        self.sending_status.lock().is_some()
    }

    /// Start the beat sender if we are playing and sending status and it is not
    /// already running. Deciding under the sender lock means racing calls to
    /// [`Self::set_playing`] and [`Self::set_sending_status`] cannot start two, or
    /// leave one running after playback or status stopped. Nothing is delivered to
    /// listeners while the lock is held.
    fn start_beat_sender_if_needed(&self) {
        let mut sender = self.beat_sender.lock();
        if sender.is_none() && self.is_playing() && self.is_sending_status() {
            *sender = Some(BeatSender::start(self.me.clone()));
        }
    }

    fn notify_beat_sender(&self) {
        if let Some(s) = self.beat_sender.lock().as_ref() {
            s.timeline_changed();
        }
    }

    /// Start or stop our simulated playback.
    pub fn set_playing(&self, playing: bool) {
        if self.playing.swap(playing, Ordering::SeqCst) == playing {
            return;
        }
        if playing {
            let beat = self.where_stopped.lock().beat();
            self.metronome.jump_to_beat(beat);
            self.start_beat_sender_if_needed();
        } else {
            if let Some(s) = self.beat_sender.lock().take() {
                s.shut_down();
            }
            *self.where_stopped.lock() = self.metronome.snapshot();
        }
    }

    pub fn is_playing(&self) -> bool {
        self.playing.load(Ordering::SeqCst)
    }

    /// Where we are in our (virtual) playback timeline.
    pub fn playback_position(&self) -> Snapshot {
        if self.is_playing() {
            self.metronome.snapshot()
        } else {
            *self.where_stopped.lock()
        }
    }

    /// Nudge our playback timeline by `ms` milliseconds.
    pub fn adjust_playback_position(&self, ms: f64) {
        if ms != 0.0 {
            self.metronome.adjust_start(-ms);
            if self.metronome.snapshot().beat() < 1 {
                self.metronome
                    .adjust_start(metronome::beats_to_milliseconds(
                        f64::from(self.metronome.beats_per_bar()),
                        self.metronome.tempo(),
                    ));
            }
            self.notify_beat_sender();
        }
    }

    /// Request the tempo master role from the current master (or just take it if none).
    pub fn become_tempo_master(&self) -> Result<(), VirtualCdjError> {
        if !self.is_sending_status() {
            return Err(VirtualCdjError::IllegalState(
                "Must be sending status updates to become the tempo master.".into(),
            ));
        }
        match self.tempo_master() {
            Some(current) => {
                let mut payload = MASTER_HANDOFF_REQUEST_PAYLOAD;
                payload[2] = self.device_number();
                payload[8] = self.device_number();
                self.requesting_master_role_from
                    .store(current.device_number(), Ordering::SeqCst);
                self.assemble_and_send(
                    PacketType::MasterHandoffRequest,
                    &payload,
                    current.address(),
                    self.device_finder.config().ports.beat,
                )?;
            }
            None => {
                if !self.master.load(Ordering::SeqCst) {
                    self.requesting_master_role_from.store(0, Ordering::SeqCst);
                    self.set_master_tempo(self.tempo());
                    self.master.store(true, Ordering::SeqCst);
                }
            }
        }
        Ok(())
    }

    /// Whether we are the tempo master.
    pub fn is_tempo_master(&self) -> bool {
        self.master.load(Ordering::SeqCst)
    }

    fn handle_master_handoff(&self, h: MasterHandoff) {
        match h {
            MasterHandoff::YieldTo(device) => {
                if self.is_tempo_master() {
                    if self.is_sending_status() && self.device_number() != device {
                        self.next_master.store(device, Ordering::SeqCst);
                        match self.latest_status_for_number(device) {
                            None => log::warn!("Unable to send master yield response to device {device}: no status seen."),
                            Some(target) => {
                                let mut payload = YIELD_ACK_PAYLOAD;
                                payload[2] = self.device_number();
                                payload[8] = self.device_number();
                                if let Err(e) = self.assemble_and_send(
                                    PacketType::MasterHandoffResponse,
                                    &payload,
                                    target.address(),
                                    self.device_finder.config().ports.update,
                                ) {
                                    log::error!("Problem sending master yield acknowledgment to player {device}: {e}");
                                }
                            }
                        }
                    }
                } else {
                    log::warn!("Ignoring instruction to yield master to device {device}: we were not tempo master.");
                }
            }
            MasterHandoff::Response(device, yielded) => {
                if yielded && self.is_sending_status() {
                    if device == self.requesting_master_role_from.load(Ordering::SeqCst) {
                        self.requesting_master_role_from.store(0, Ordering::SeqCst);
                        self.master_yielded_from.store(device, Ordering::SeqCst);
                    } else {
                        log::warn!(
                            "Ignoring unexpected master yield response from player {device}."
                        );
                    }
                } else if !yielded {
                    log::warn!(
                        "Ignoring master yield response with unexpected non-yielding value."
                    );
                }
            }
        }
    }

    /// Turn our sync mode on or off.
    pub fn set_synced(&self, sync: bool) {
        if self.synced.load(Ordering::SeqCst) != sync {
            self.following_master
                .store(sync && self.is_sending_status(), Ordering::SeqCst);
            if !self.is_tempo_master() && self.tempo_master().is_some() {
                let t = self.master_tempo();
                if t > 0.0 {
                    self.set_tempo(t);
                }
            }
        }
        self.synced.store(sync, Ordering::SeqCst);
    }

    pub fn is_synced(&self) -> bool {
        self.synced.load(Ordering::SeqCst)
    }

    pub fn set_on_air(&self, audible: bool) {
        self.on_air.store(audible, Ordering::SeqCst);
    }

    pub fn is_on_air(&self) -> bool {
        self.on_air.load(Ordering::SeqCst)
    }

    /// Set the tempo of our virtual playback.
    pub fn set_tempo(&self, bpm: f64) {
        if bpm <= 0.0 {
            return;
        }
        let old = self.metronome.tempo();
        self.metronome.set_tempo(bpm);
        self.notify_beat_sender();
        if self.is_tempo_master() && (bpm - old).abs() > self.settings.lock().tempo_epsilon {
            self.tempo_changed.deliver(&bpm);
        }
    }

    pub fn tempo(&self) -> f64 {
        self.metronome.tempo()
    }

    /// Jump our virtual playback to a beat.
    pub fn jump_to_beat(&self, beat: i64) {
        const MAX_BEAT: i64 = 65536;
        let beat = if beat < 1 {
            1
        } else if beat <= MAX_BEAT {
            beat
        } else {
            ((beat - 1) % MAX_BEAT) + 1
        };
        if self.is_playing() {
            self.metronome.jump_to_beat(beat);
        } else {
            let t = self.metronome.time_of_beat(beat);
            *self.where_stopped.lock() = self.metronome.snapshot_at(t);
        }
    }

    /// Send a beat packet describing a point in our timeline.
    fn send_beat_snapshot(&self, snapshot: &Snapshot) -> i64 {
        let mut payload = BEAT_PAYLOAD;
        let n = self.device_number();
        payload[0x02] = n;
        let interval = snapshot.beat_interval() as u64;
        util::number_to_bytes(interval, &mut payload, 0x05, 4);
        util::number_to_bytes(interval * 2, &mut payload, 0x09, 4);
        util::number_to_bytes(interval * 4, &mut payload, 0x11, 4);
        util::number_to_bytes(interval * 8, &mut payload, 0x19, 4);
        let beats_left = 5 - i64::from(snapshot.beat_within_bar());
        let next_bar = (snapshot.beat_interval() * beats_left as f64) as u64;
        util::number_to_bytes(next_bar, &mut payload, 0x0d, 4);
        util::number_to_bytes(
            next_bar + snapshot.bar_interval() as u64,
            &mut payload,
            0x15,
            4,
        );
        util::number_to_bytes(
            (snapshot.tempo() * 100.0).round() as u64,
            &mut payload,
            0x3b,
            2,
        );
        payload[0x3d] = snapshot.beat_within_bar() as u8;
        payload[0x40] = n;
        if let Some(dest) = self.broadcast_address() {
            if let Err(e) = self.assemble_and_send(
                PacketType::Beat,
                &payload,
                dest,
                self.device_finder.config().ports.beat,
            ) {
                log::error!("VirtualCdj failed to send beat packet: {e}");
            }
        }
        snapshot.beat()
    }

    /// Send a beat packet for the current playback position.
    pub fn send_beat(&self) -> i64 {
        let s = self.playback_position();
        self.send_beat_snapshot(&s)
    }

    fn avoid_beat_packet(&self) -> Snapshot {
        let mut state = self.playback_position();
        let mut distance = state.distance_from_beat();
        while self.is_playing()
            && ((distance < 0.0 && distance.abs() <= BeatSender::SLEEP_THRESHOLD)
                || (0.0..=BeatSender::BEAT_THRESHOLD + 1.0).contains(&distance))
        {
            thread::sleep(Duration::from_millis(2));
            state = self.playback_position();
            distance = state.distance_from_beat();
        }
        state
    }

    /// Build the status payload we would send right now.
    pub fn build_status_payload(&self, state: &Snapshot) -> [u8; 0xfd] {
        let playing = self.is_playing();
        let master = self.is_tempo_master();
        let mut payload = STATUS_PAYLOAD;
        let n = self.device_number();
        payload[0x02] = n;
        payload[0x05] = n;
        payload[0x08] = u8::from(playing);
        payload[0x09] = n;
        payload[0x5c] = if playing { 3 } else { 5 };
        util::number_to_bytes(
            u64::from(self.sync_counter.load(Ordering::SeqCst)),
            &mut payload,
            0x65,
            4,
        );
        payload[0x6a] = 0x84
            + if playing { 0x40 } else { 0 }
            + if master { 0x20 } else { 0 }
            + if self.is_synced() { 0x10 } else { 0 }
            + if self.is_on_air() { 0x08 } else { 0 };
        payload[0x6c] = if playing { 0x7a } else { 0x7e };
        util::number_to_bytes((self.tempo() * 100.0).round() as u64, &mut payload, 0x73, 2);
        payload[0x7e] = if playing { 9 } else { 1 };
        payload[0x7f] = u8::from(master);
        payload[0x80] = self.next_master.load(Ordering::SeqCst);
        util::number_to_bytes(state.beat().max(0) as u64, &mut payload, 0x81, 4);
        payload[0x87] = state.beat_within_bar() as u8;
        util::number_to_bytes(
            u64::from(self.packet_counter.fetch_add(1, Ordering::SeqCst) + 1),
            &mut payload,
            0xa9,
            4,
        );
        payload
    }

    fn send_status(&self) {
        let state = self.avoid_beat_packet();
        let payload = self.build_status_payload(&state);
        let name = self.keep_alive.lock()
            [DEVICE_NAME_OFFSET..DEVICE_NAME_OFFSET + DEVICE_NAME_LENGTH]
            .to_vec();
        let packet = util::build_packet(PacketType::CdjStatus, &name, &payload);
        let port = self.device_finder.config().ports.update;
        let rt = self.runtime.read();
        let Some(rt) = rt.as_ref() else { return };
        for device in self.device_finder.current_devices() {
            if let Err(e) = rt
                .socket
                .send_to(&packet, SocketAddrV4::new(device.address, port))
            {
                log::warn!("Unable to send status packet to {device:?}: {e}");
            }
        }
    }
}

impl std::fmt::Debug for VirtualCdj {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "VirtualCdj[number:{}, name:{}, active:{}, localAddress:{:?}, masterTempo:{}, sendingStatus:{}]",
            self.device_number(),
            self.device_name(),
            self.is_running(),
            self.local_address(),
            self.master_tempo(),
            self.is_sending_status()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_payload_is_well_formed() {
        assert_eq!(0x1f + STATUS_PAYLOAD.len(), 0x11c);
        assert_eq!(
            util::bytes_to_number(&STATUS_PAYLOAD, 3, 2) as usize,
            0x11c - 0x24
        );
    }

    #[test]
    fn announcement_packets_have_name_at_0x0c() {
        let p = announcement_packet(
            PacketType::DeviceHello,
            "beat-link",
            &[0x01, 0x04, 0x00, 0x26, 0x01, 0x40],
        );
        assert_eq!(p.len(), 0x26);
        assert_eq!(util::read_name(&p, 0x0c, 20), "beat-link");
        assert_eq!(
            util::validate_header(&p, util::ANNOUNCEMENT_PORT),
            Some(PacketType::DeviceHello)
        );
    }

    #[test]
    fn keep_alive_template_layout() {
        assert_eq!(KEEP_ALIVE_TEMPLATE.len(), 0x36);
        assert_eq!(
            util::read_name(&KEEP_ALIVE_TEMPLATE, DEVICE_NAME_OFFSET, DEVICE_NAME_LENGTH),
            "beat-link"
        );
        assert_eq!(
            util::validate_header(&KEEP_ALIVE_TEMPLATE, util::ANNOUNCEMENT_PORT),
            Some(PacketType::DeviceKeepAlive)
        );
    }

    // ------------------------------------------------------------------ player numbers on loopback
    //
    // These join a network on 127.0.0.1 using private ports. The other players are
    // handed straight to the device finder, and their claim packets straight to the
    // virtual CDJ, so they run on any platform.

    use crate::network::{NetworkConfig, Ports};

    fn wait_for(timeout: Duration, f: impl Fn() -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if f() {
                return true;
            }
            thread::sleep(Duration::from_millis(20));
        }
        false
    }

    fn loopback_cdj(
        base_port: u16,
        settings: VirtualCdjSettings,
    ) -> (Arc<DeviceFinder>, Arc<VirtualCdj>) {
        let config = NetworkConfig {
            ports: Ports {
                announcement: base_port,
                beat: base_port + 1,
                update: base_port + 2,
            },
            bind_address: Ipv4Addr::LOCALHOST,
            forced_interface: Some(InterfaceAddress {
                interface_name: "lo".into(),
                address: Ipv4Addr::LOCALHOST,
                prefix_length: 8,
                broadcast: Ipv4Addr::LOCALHOST,
                hardware_address: Some([2, 0, 0, 0, 0, 1]),
                index: None,
            }),
        };
        let finder = DeviceFinder::new(config);
        let vcdj = VirtualCdj::new(finder.clone(), BeatFinder::new(finder.clone()));
        vcdj.configure(VirtualCdjSettings {
            device_name: "test".into(),
            use_standard_player_number: true,
            send_status: true,
            claim_interval: Duration::from_millis(5),
            self_assignment_watch_period: Duration::ZERO,
            standard_number_wait: Duration::from_millis(200),
            device_wait: Duration::from_secs(2),
            ..settings
        });
        (finder, vcdj)
    }

    fn player_address(number: u8) -> Ipv4Addr {
        Ipv4Addr::new(127, 0, 0, 10 + number)
    }

    /// A player that announced itself `age_ms` ago.
    fn player(number: u8, age_ms: u64) -> DeviceAnnouncement {
        DeviceAnnouncement {
            address: player_address(number),
            timestamp: crate::clock::current_time_millis() - age_ms,
            name: "CDJ-2000NXS2".into(),
            number,
            bytes: Vec::new(),
        }
    }

    /// A player finishing its claim on `number` (stage 3), as when a mixer assigns it.
    fn claim(number: u8) -> SpecialAnnouncement {
        let mut data = announcement_packet(
            PacketType::DeviceNumberStage3,
            "CDJ-3000",
            &[0x01, 0x03, 0x00, 0x26, 0x0d, 0x00],
        );
        data[0x24] = number;
        SpecialAnnouncement {
            kind: PacketType::DeviceNumberStage3,
            data,
            address: player_address(number),
        }
    }

    #[test]
    fn learns_the_waveform_color_of_a_deck_media() {
        let (finder, vcdj) = loopback_cdj(48100, VirtualCdjSettings::default());
        let status = crate::packets::CdjStatusBuilder {
            device_number: 2,
            track_source_player: 17,
            track_source_slot: TrackSourceSlot::Collection,
            track_type: TrackType::Rekordbox,
            rekordbox_id: 7,
            ..Default::default()
        }
        .build();
        vcdj.process_update(DeviceUpdate::Cdj(Arc::new(status)));
        assert_eq!(
            vcdj.media_waveform_style(2),
            None,
            "the media has not answered yet"
        );
        // rbxport's answer for a 3Band stick, as a CDJ-3000 received it from device 17.
        let response = "5173707431576d4a4f4c4772656b6f7264626f7800000000000000000000000101110024110400001234567800000001010104010101000002000000000000000000000000000000";
        let bytes: Vec<u8> = (0..response.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&response[i..i + 2], 16).unwrap())
            .collect();
        assert!(vcdj.build_update(&bytes, player_address(17)).is_none());
        assert_eq!(vcdj.media_waveform_style(2), Some(WaveformStyle::ThreeBand));
        assert_eq!(
            vcdj.media_waveform_style(3),
            None,
            "no status from player 3"
        );
        finder.stop();
    }

    #[test]
    fn takes_the_highest_free_player_number_and_sends_status() {
        let (finder, vcdj) = loopback_cdj(48110, VirtualCdjSettings::default());
        finder.process_announcement(player(1, 0));
        finder.process_announcement(player(2, 0));
        vcdj.start().expect("start");
        assert_eq!(vcdj.device_number(), 4);
        assert!(vcdj.is_sending_status());
        vcdj.stop();
        finder.stop();
    }

    #[test]
    fn gives_a_player_number_to_a_real_player_that_claims_it() {
        let (finder, vcdj) = loopback_cdj(48120, VirtualCdjSettings::default());
        finder.process_announcement(player(1, 0));
        finder.process_announcement(player(2, 0));
        vcdj.start().expect("start");
        assert_eq!(vcdj.device_number(), 4);

        vcdj.handle_special_announcement(&claim(4));
        assert!(vcdj.is_changing_number());
        assert!(!vcdj.is_sending_status());
        assert!(wait_for(Duration::from_secs(5), || !vcdj.is_changing_number()));
        assert!(vcdj.is_running());
        assert_eq!(
            vcdj.device_number(),
            3,
            "4 is held back for the player that claimed it"
        );
        assert!(vcdj.is_sending_status());
        vcdj.stop();
        finder.stop();
    }

    #[test]
    fn defends_a_number_it_was_told_to_use() {
        let settings = VirtualCdjSettings {
            device_number: 3,
            ..Default::default()
        };
        let (finder, vcdj) = loopback_cdj(48130, settings);
        finder.process_announcement(player(1, 0));
        vcdj.start().expect("start");
        assert_eq!(vcdj.device_number(), 3);

        vcdj.handle_special_announcement(&claim(3));
        assert!(!vcdj.is_changing_number());
        assert_eq!(vcdj.device_number(), 3);
        assert!(vcdj.is_sending_status());
        vcdj.stop();
        finder.stop();
    }

    #[test]
    fn waits_above_six_then_moves_into_a_freed_player_number() {
        let (finder, vcdj) = loopback_cdj(48140, VirtualCdjSettings::default());
        // Player 2's last announcement is old, so it drops off the network in about 1.5 s.
        for number in 1..=4 {
            let age = if number == 2 {
                crate::device_finder::MAXIMUM_AGE_MS - 1500
            } else {
                0
            };
            finder.process_announcement(player(number, age));
        }
        vcdj.start().expect("start");
        assert_eq!(vcdj.device_number(), 7, "never 5 or 6");
        assert!(!vcdj.is_sending_status());

        assert!(
            wait_for(Duration::from_secs(6), || vcdj.device_number() == 2
                && vcdj.is_sending_status()),
            "still device {}",
            vcdj.device_number()
        );
        vcdj.stop();
        finder.stop();
    }

    #[test]
    fn a_device_that_leaves_takes_its_status_and_master_role_with_it() {
        let (finder, vcdj) = loopback_cdj(48190, VirtualCdjSettings::default());
        let status = crate::packets::CdjStatusBuilder {
            device_number: 1,
            master: true,
            ..Default::default()
        }
        .build();
        let address = status.address();
        vcdj.process_update(DeviceUpdate::Cdj(Arc::new(status)));
        assert!(vcdj.tempo_master().is_some());
        assert!(vcdj.latest_status_for_number(1).is_some());

        vcdj.forget_device(address, 2);
        assert!(vcdj.tempo_master().is_some(), "another device's loss changes nothing");

        vcdj.forget_device(address, 1);
        assert!(vcdj.tempo_master().is_none());
        assert!(vcdj.latest_status_for_number(1).is_none());
        finder.stop();
    }

    #[test]
    fn stale_state_from_a_late_update_does_not_survive_a_restart() {
        let (finder, vcdj) = loopback_cdj(48150, VirtualCdjSettings::default());
        finder.process_announcement(player(1, 0));
        vcdj.start().expect("start");
        let socket = vcdj
            .runtime
            .read()
            .as_ref()
            .expect("runtime")
            .socket
            .clone();
        assert!(vcdj.owns_socket(&socket));
        vcdj.stop();
        assert!(
            !vcdj.owns_socket(&socket),
            "late packets on the old socket are dropped"
        );
        // An update the receiver was already handling as we stopped.
        let status = crate::packets::CdjStatusBuilder {
            device_number: 1,
            master: true,
            ..Default::default()
        }
        .build();
        vcdj.process_update(DeviceUpdate::Cdj(Arc::new(status)));
        assert!(vcdj.tempo_master().is_some());
        vcdj.start().expect("restart");
        assert!(
            vcdj.tempo_master().is_none(),
            "stale tempo master survived the restart"
        );
        assert!(
            vcdj.latest_status_for_number(1).is_none(),
            "stale status survived the restart"
        );
        vcdj.stop();
        finder.stop();
    }

    #[test]
    fn watch_period_survives_the_clock_stepping_backwards() {
        assert_eq!(remaining_watch_ms(1_000, 1_000, 500), 500);
        assert_eq!(remaining_watch_ms(1_200, 1_000, 500), 300);
        assert_eq!(remaining_watch_ms(1_600, 1_000, 500), 0);
        // The first device was seen "in the future" after the clock stepped back.
        assert_eq!(remaining_watch_ms(1_000, 3_600_000, 500), 500);
    }

    #[test]
    fn sync_counter_wraps_instead_of_overflowing() {
        assert_eq!(next_sync_counter(41), 42);
        assert_eq!(next_sync_counter(u32::MAX), 0);
    }

    #[test]
    fn pssi_reassembly_restarts_on_fragment_zero() {
        let mut tracker = Vec::new();
        // A transfer whose final fragment was lost.
        assert_eq!(add_pssi_fragment(&mut tracker, 0, 2, &[1, 2]), None);
        assert_eq!(add_pssi_fragment(&mut tracker, 1, 2, &[3, 4]), None);
        // The next one starts afresh, so the leftovers do not corrupt it.
        assert_eq!(add_pssi_fragment(&mut tracker, 0, 1, &[5, 6]), None);
        assert_eq!(
            add_pssi_fragment(&mut tracker, 1, 1, &[7, 0, 0]),
            Some(vec![5, 6, 7])
        );
        assert!(tracker.is_empty());
        assert_eq!(add_pssi_fragment(&mut tracker, 0, 0, &[9]), Some(vec![9]));
        // A transfer whose start was lost is ignored rather than returned short.
        let mut tracker = Vec::new();
        assert_eq!(add_pssi_fragment(&mut tracker, 1, 2, &[3, 4]), None);
        assert_eq!(add_pssi_fragment(&mut tracker, 2, 2, &[5]), None);
        assert!(tracker.is_empty());
        // Fragments that never end are dropped once they pass the cap.
        assert_eq!(add_pssi_fragment(&mut tracker, 0, 200, &[1; 2048]), None);
        for n in 1..200 {
            assert_eq!(add_pssi_fragment(&mut tracker, n, 200, &[1; 2048]), None);
        }
        assert!(tracker.len() <= 64 * 1024);
    }

    #[test]
    fn dropping_a_beat_sender_stops_its_thread() {
        let sender = BeatSender::start(Weak::new());
        let running = sender.running.clone();
        drop(sender);
        assert!(!running.load(Ordering::SeqCst));
    }
}
