//! Our presence on the link as a rekordbox source.
//!
//! Once a player or mixer is heard, we run rekordbox's startup ladder (three
//! first-stage claims, then probes for the six numbers rekordbox reserves),
//! settle on 17 or 18, and from then on broadcast a keep-alive every two
//! seconds and a status packet five times a second. On the status port we
//! greet each player, and answer its identity, media, device property and
//! settings questions; only then does it list us as a Link source.

use super::packets::{
    self, announce_kind, status_kind, StatusFacts, CLAIM_NUMBERS, PREFERRED_NUMBERS,
};
use super::{LinkExportState, Shared};
use crate::device_finder::DeviceFinder;
use crate::network::InterfaceAddress;
use crate::virtual_cdj::VirtualCdj;
use crossbeam_channel::Receiver;
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_millis(100);
const KEEP_ALIVE_EVERY: Duration = Duration::from_millis(2000);
const STATUS_EVERY: Duration = Duration::from_millis(200);
const POLL: Duration = Duration::from_millis(20);
const DISCOVERY_SENDS: u8 = 3;
const PROBE_ROUNDS: u8 = 6;
/// Device types whose keep-alive brings a rekordbox link up: players, mixers.
const LINK_UP_TYPES: [u8; 4] = [1, 2, 3, 7];
/// Where the device type sits in a keep-alive.
const DEVICE_TYPE_OFFSET: usize = 0x34;

/// A packet heard on one of the DJ Link ports.
#[derive(Debug, Clone)]
pub(super) struct Heard {
    pub from: Ipv4Addr,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Join {
    Waiting,
    Discovery { sent: u8 },
    Probing { round: u8, index: usize },
    Running(u8),
    Failed,
}

/// Everything the presence threads need.
pub(super) struct Presence {
    pub shared: Arc<Shared>,
    pub device_finder: Arc<DeviceFinder>,
    pub virtual_cdj: Arc<VirtualCdj>,
    pub interface: InterfaceAddress,
    /// Bound to an ephemeral port on the DJ Link interface, for broadcasts.
    pub sender: UdpSocket,
}

impl Presence {
    fn broadcast(&self, packet: &[u8], port: u16, what: &str) {
        if let Err(e) = self
            .sender
            .send_to(packet, SocketAddrV4::new(self.interface.broadcast, port))
        {
            log::debug!("Link Export: {what} not broadcast: {e}");
        }
    }

    /// Unicast from our status port (50002), as rekordbox replies.
    fn reply(&self, packet: &[u8], to: Ipv4Addr, what: &str) {
        let dest = SocketAddrV4::new(to, self.update_port());
        if let Err(e) = self.virtual_cdj.send_from_update_port(packet, dest) {
            log::debug!("Link Export: {what} to {to} not sent: {e}");
        }
    }

    fn announce_port(&self) -> u16 {
        self.device_finder.config().ports.announcement
    }

    fn update_port(&self) -> u16 {
        self.device_finder.config().ports.update
    }

    fn link_up_heard(&self) -> bool {
        self.device_finder.current_devices().iter().any(|d| {
            d.bytes
                .get(DEVICE_TYPE_OFFSET)
                .is_some_and(|t| LINK_UP_TYPES.contains(t))
        })
    }

    fn numbers_in_use(&self) -> Vec<u8> {
        self.device_finder
            .current_devices()
            .iter()
            .map(|d| d.number)
            .collect()
    }

    fn peers(&self) -> u8 {
        u8::try_from(self.device_finder.current_devices().len() + 1).unwrap_or(u8::MAX)
    }
}

/// Join the link and keep announcing ourselves until the service stops.
pub(super) fn run_announcer(presence: Arc<Presence>, heard: Receiver<Heard>) {
    let shared = presence.shared.clone();
    let mac = presence.interface.announced_hardware_address();
    let ip = presence.interface.address;
    let mut join = Join::Waiting;
    let mut in_use = [false; CLAIM_NUMBERS.len()];
    let mut next = Instant::now();
    shared.set_state(LinkExportState::WaitingForPlayers);
    while shared.is_running() {
        // Hear what others say about numbers.
        while let Ok(packet) = heard.try_recv() {
            if packet.from == ip {
                continue;
            }
            match packets::kind_of(&packet.bytes) {
                Some(announce_kind::NUMBER_IN_USE) => {
                    if let Some(n) = packets::decode_number_in_use(&packet.bytes) {
                        mark_in_use(&mut in_use, n);
                    }
                }
                Some(announce_kind::CLAIM_STAGE2) => {
                    if let (Join::Running(ours), Some((_, n, counter))) =
                        (join, packets::decode_probe(&packet.bytes))
                    {
                        if n == ours {
                            log::info!(
                                "Link Export: {} asked for our number {ours}; defending it",
                                packet.from
                            );
                            presence.broadcast(
                                &packets::number_in_use(ours, counter),
                                presence.announce_port(),
                                "number defence",
                            );
                        }
                    }
                }
                Some(announce_kind::KEEP_ALIVE)
                    if join == Join::Waiting
                        && packet
                            .bytes
                            .get(DEVICE_TYPE_OFFSET)
                            .is_some_and(|t| LINK_UP_TYPES.contains(t)) =>
                {
                    join = Join::Discovery { sent: 0 };
                }
                _ => {}
            }
        }
        let now = Instant::now();
        if now < next {
            std::thread::sleep(POLL);
            continue;
        }
        let was_running = matches!(join, Join::Running(_));
        join = step(&presence, join, &mut in_use, mac, ip);
        next = match join {
            // Announce at once on joining rather than two seconds from now.
            Join::Running(_) if !was_running => now,
            Join::Running(_) => now + KEEP_ALIVE_EVERY,
            Join::Waiting => now + Duration::from_millis(500),
            _ => now + TICK,
        };
        if join == Join::Failed {
            break;
        }
    }
    shared.set_number(0);
}

fn mark_in_use(in_use: &mut [bool; CLAIM_NUMBERS.len()], number: u8) {
    if let Some(i) = CLAIM_NUMBERS.iter().position(|&n| n == number) {
        in_use[i] = true;
    }
}

/// One step of the join, or one keep-alive once joined.
fn step(
    p: &Presence,
    join: Join,
    in_use: &mut [bool; CLAIM_NUMBERS.len()],
    mac: [u8; 6],
    ip: Ipv4Addr,
) -> Join {
    match join {
        Join::Waiting => {
            if p.link_up_heard() {
                p.shared.set_state(LinkExportState::Joining);
                Join::Discovery { sent: 0 }
            } else {
                Join::Waiting
            }
        }
        Join::Discovery { sent } => {
            p.shared.set_state(LinkExportState::Joining);
            let counter = sent + 1;
            p.broadcast(
                &packets::claim_stage1(mac, counter),
                p.announce_port(),
                "claim",
            );
            if counter >= DISCOVERY_SENDS {
                Join::Probing { round: 1, index: 0 }
            } else {
                Join::Discovery { sent: counter }
            }
        }
        Join::Probing {
            mut round,
            mut index,
        } => {
            for n in p.numbers_in_use() {
                mark_in_use(in_use, n);
            }
            loop {
                if round > PROBE_ROUNDS {
                    return choose(p, in_use);
                }
                if index >= CLAIM_NUMBERS.len() {
                    round += 1;
                    index = 0;
                    continue;
                }
                if in_use[index] {
                    index += 1;
                    continue;
                }
                break;
            }
            p.broadcast(
                &packets::claim_stage2(mac, ip, CLAIM_NUMBERS[index], round),
                p.announce_port(),
                "probe",
            );
            Join::Probing {
                round,
                index: index + 1,
            }
        }
        Join::Running(number) => {
            p.broadcast(
                &packets::keep_alive(number, mac, ip, p.peers()),
                p.announce_port(),
                "keep-alive",
            );
            Join::Running(number)
        }
        Join::Failed => Join::Failed,
    }
}

fn choose(p: &Presence, in_use: &[bool; CLAIM_NUMBERS.len()]) -> Join {
    let free = PREFERRED_NUMBERS.iter().copied().find(|n| {
        CLAIM_NUMBERS
            .iter()
            .position(|c| c == n)
            .is_some_and(|i| !in_use[i])
    });
    match free {
        Some(number) => {
            log::info!("Link Export: sharing the collection as device {number}");
            p.shared.set_number(number);
            p.shared.set_state(LinkExportState::Online { number });
            Join::Running(number)
        }
        None => {
            let why = "device numbers 17 and 18 are both taken (is rekordbox already sharing on this network?)";
            log::error!("Link Export: {why}");
            p.shared.set_state(LinkExportState::Failed(why.to_owned()));
            Join::Failed
        }
    }
}

/// Broadcast our status and answer the players on the status port.
pub(super) fn run_status(presence: Arc<Presence>, heard: Receiver<Heard>) {
    let shared = presence.shared.clone();
    let mut next_status = Instant::now();
    let mut beat: u8 = 1;
    while shared.is_running() {
        let ours = shared.number();
        if ours != 0 && Instant::now() >= next_status {
            next_status = Instant::now() + STATUS_EVERY;
            let master = presence.virtual_cdj.tempo_master().is_some();
            let bpm_x100 = if master {
                (presence.virtual_cdj.master_tempo() * 100.0).round() as u16
            } else {
                0
            };
            let facts = StatusFacts {
                bpm_x100,
                beat: if bpm_x100 != 0 { beat } else { 0 },
            };
            beat = beat % 4 + 1;
            presence.broadcast(
                &packets::status(ours, facts),
                presence.update_port(),
                "status",
            );
        }
        let packet = match heard.recv_timeout(POLL) {
            Ok(packet) => packet,
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
        };
        if ours == 0 || packet.from == presence.interface.address {
            continue;
        }
        answer(&presence, ours, &packet);
    }
}

fn answer(p: &Presence, ours: u8, packet: &Heard) {
    let catalog = p.shared.catalog();
    match packets::kind_of(&packet.bytes) {
        Some(status_kind::IDENTITY_QUERY) => {
            log::debug!("Link Export: {} asked who we are", packet.from);
            p.reply(
                &packets::identity(ours, &p.shared.computer_name()),
                packet.from,
                "identity",
            );
        }
        Some(status_kind::MEDIA_QUERY) => {
            let Some(query) = packets::decode_media_query(&packet.bytes) else {
                return;
            };
            if query.device == ours
                && [packets::SLOT_COLLECTION, packets::SLOT_COLLECTION_LEGACY].contains(&query.slot)
            {
                let tracks = u32::try_from(catalog.track_count()).unwrap_or(u32::MAX);
                let playlists = u32::try_from(catalog.playlist_count()).unwrap_or(u32::MAX);
                p.reply(
                    &packets::media_response(ours, query.slot, tracks, playlists),
                    query.from,
                    "media response",
                );
            }
        }
        Some(status_kind::PROPERTY_QUERY) => p.reply(
            &packets::property_response(ours),
            packet.from,
            "property response",
        ),
        Some(status_kind::SETTINGS_REQUEST) => {
            p.reply(
                &packets::settings_response(ours, catalog.settings),
                packet.from,
                "settings response",
            );
        }
        Some(status_kind::PLAYER_STATUS) => {
            if p.shared.first_status_from(packet.from) {
                log::debug!("Link Export: greeting {}", packet.from);
                p.reply(&packets::greeting(ours), packet.from, "greeting");
            }
        }
        Some(status_kind::LOAD_TRACK_ACK) => {
            log::info!("Link Export: {} acknowledged a track load", packet.from)
        }
        _ => {}
    }
}
