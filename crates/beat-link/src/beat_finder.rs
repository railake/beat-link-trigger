//! Watches port 50001 for beats, precise positions, on-air reports, sync control,
//! fader start and tempo master handoff packets. Port of `BeatFinder`.

use crate::device_finder::DeviceFinder;
use crate::listeners::ListenerSet;
use crate::network;
use crate::packets::{Beat, PrecisePosition, XDJ_AZ_NAME};
use crate::util::{self, PacketType};
use parking_lot::{Mutex, RwLock};
use std::collections::BTreeSet;
use std::io;
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;

/// A command telling us to start and/or stop playing (from a mixer's fader start).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FaderStart {
    pub start: BTreeSet<u8>,
    pub stop: BTreeSet<u8>,
}

/// A request from a player that we hand it the tempo master role, or its response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MasterHandoff {
    /// Device `n` is asking the current master to yield to it.
    YieldTo(u8),
    /// Device `n` responded to our request; `true` if it agreed to yield.
    Response(u8, bool),
}

/// Sync control commands: become master, or turn sync on/off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncCommand {
    BecomeMaster,
    SyncOn,
    SyncOff,
}

type BeatEnricher = Arc<dyn Fn(&mut Beat) + Send + Sync>;

/// Listens on the beat port.
pub struct BeatFinder {
    device_finder: Arc<DeviceFinder>,
    running: AtomicBool,
    socket: Mutex<Option<Arc<UdpSocket>>>,
    enricher: RwLock<Option<BeatEnricher>>,
    last_xdj_az_on_air: AtomicU64,
    /// Delivered before `beat`, for the virtual CDJ and time finder.
    pub beat_internal: ListenerSet<Arc<Beat>>,
    pub beat: ListenerSet<Arc<Beat>>,
    pub precise_position: ListenerSet<Arc<PrecisePosition>>,
    pub on_air: ListenerSet<BTreeSet<u8>>,
    pub sync: ListenerSet<SyncCommand>,
    pub master_handoff: ListenerSet<MasterHandoff>,
    pub fader_start: ListenerSet<FaderStart>,
    pub lifecycle: ListenerSet<bool>,
    /// Called with every packet received on the beat port (before filtering).
    pub raw_packet: ListenerSet<network::RawPacket>,
}

impl BeatFinder {
    pub fn new(device_finder: Arc<DeviceFinder>) -> Arc<Self> {
        Arc::new(BeatFinder {
            device_finder,
            running: AtomicBool::new(false),
            socket: Mutex::new(None),
            enricher: RwLock::new(None),
            last_xdj_az_on_air: AtomicU64::new(0),
            beat_internal: ListenerSet::new(),
            beat: ListenerSet::new(),
            precise_position: ListenerSet::new(),
            on_air: ListenerSet::new(),
            sync: ListenerSet::new(),
            master_handoff: ListenerSet::new(),
            fader_start: ListenerSet::new(),
            lifecycle: ListenerSet::new(),
            raw_packet: ListenerSet::new(),
        })
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    /// Install the function that fills in context-dependent beat fields.
    pub fn set_enricher<F>(&self, f: F)
    where
        F: Fn(&mut Beat) + Send + Sync + 'static,
    {
        *self.enricher.write() = Some(Arc::new(f));
    }

    pub fn start(self: &Arc<Self>) -> io::Result<()> {
        let mut guard = self.socket.lock();
        if guard.is_some() {
            return Ok(());
        }
        let config = self.device_finder.config().clone();
        let socket = Arc::new(network::bind_udp(SocketAddrV4::new(
            config.bind_address,
            config.ports.beat,
        ))?);
        if let Err(e) = network::enable_arrival_interface(&socket) {
            log::warn!("Unable to learn which interface beat packets arrive on: {e}");
        }
        if let Err(e) = network::enable_arrival_time(&socket) {
            log::warn!("Unable to learn when beat packets arrive: {e}");
        }
        *guard = Some(socket.clone());
        self.running.store(true, Ordering::SeqCst);
        drop(guard);
        let me = Arc::downgrade(self);
        thread::Builder::new()
            .name("beat-link BeatFinder receiver".into())
            .spawn(move || {
                network::prioritize_receiver_thread();
                let mut buffer = [0u8; network::MAX_PACKET_SIZE];
                loop {
                    let Some(finder) = me.upgrade() else { break };
                    if !finder.owns(&socket) {
                        break;
                    }
                    match network::recv_arrival(&socket, &mut buffer) {
                        Ok(network::Arrival {
                            len,
                            from,
                            interface: arrival,
                            time,
                        }) => {
                            // We may have been stopped (or restarted) while blocked in recv.
                            if !finder.owns(&socket) {
                                break;
                            }
                            if let Some(address) = network::ipv4_of(&from) {
                                if !finder.raw_packet.is_empty() {
                                    finder.raw_packet.deliver(&network::RawPacket {
                                        port: util::BEAT_PORT,
                                        address,
                                        interface: arrival,
                                        bytes: buffer[..len].to_vec(),
                                    });
                                }
                                let df = &finder.device_finder;
                                if !df.is_address_ignored(address)
                                    && df.accept_arrival(address, arrival)
                                {
                                    finder.handle_packet_at(&buffer[..len], address, time);
                                }
                            }
                        }
                        Err(e) if network::is_timeout(&e) => {}
                        Err(e) => {
                            if finder.owns(&socket) {
                                log::warn!("Problem reading from beat socket, stopping: {e}");
                                finder.stop();
                            }
                            break;
                        }
                    }
                }
            })?;
        self.lifecycle.deliver(&true);
        Ok(())
    }

    /// Whether `socket` is the one the current session listens on. A receiver left
    /// over from a stopped (or quickly restarted) session uses this to exit instead
    /// of processing late packets or running alongside the new receiver.
    fn owns(&self, socket: &Arc<UdpSocket>) -> bool {
        self.socket
            .lock()
            .as_ref()
            .is_some_and(|s| Arc::ptr_eq(s, socket))
    }

    pub fn stop(&self) {
        if self.socket.lock().take().is_some() {
            self.running.store(false, Ordering::SeqCst);
            self.lifecycle.deliver(&false);
        }
    }

    /// Whether an XDJ-AZ in Pro DJ Link mode has reported on-air channels recently.
    pub fn can_see_xdj_az_in_pro_dj_link_mode(&self) -> bool {
        let saw = self.last_xdj_az_on_air.load(Ordering::SeqCst);
        saw != 0 && crate::clock::monotonic_nanos().saturating_sub(saw) < 1_000_000_000
    }

    /// Interpret a packet received on the beat port. Public so that simulated
    /// devices and tests can inject packets.
    pub fn handle_packet(&self, data: &[u8], address: Ipv4Addr) {
        self.handle_packet_at(data, address, None);
    }

    /// Handle a packet that reached the socket at `arrived` (on the monotonic clock),
    /// when the kernel reported that; otherwise it is stamped as it is parsed.
    pub fn handle_packet_at(&self, data: &[u8], address: Ipv4Addr, arrived: Option<u64>) {
        let Some(kind) = util::validate_header(data, util::BEAT_PORT) else {
            return;
        };
        let name = util::read_name(data, 0x0b, 20);
        if self.device_finder.is_device_name_ignored(&name) {
            return;
        }
        match kind {
            PacketType::Beat => match Beat::parse(data, address) {
                Ok(mut beat) => {
                    if let Some(t) = arrived {
                        beat.header.timestamp = t;
                    }
                    if let Some(e) = self.enricher.read().clone() {
                        e(&mut beat);
                    }
                    let beat = Arc::new(beat);
                    self.beat_internal.deliver(&beat);
                    self.beat.deliver(&beat);
                }
                Err(e) => log::debug!("Ignoring beat packet: {e}"),
            },
            PacketType::PrecisePosition => match PrecisePosition::parse(data, address) {
                Ok(mut p) => {
                    if let Some(t) = arrived {
                        p.header.timestamp = t;
                    }
                    self.precise_position.deliver(&Arc::new(p));
                }
                Err(e) => log::debug!("Ignoring precise position packet: {e}"),
            },
            PacketType::ChannelsOnAir => {
                if data.len() >= 0x2d {
                    let mut audible = BTreeSet::new();
                    for channel in 1..=4u8 {
                        if data[0x23 + channel as usize] != 0 {
                            audible.insert(channel);
                        }
                    }
                    if data.len() >= 0x35 {
                        for channel in 5..=6u8 {
                            if data[0x28 + channel as usize] != 0 {
                                audible.insert(channel);
                            }
                        }
                    }
                    if name == XDJ_AZ_NAME {
                        self.last_xdj_az_on_air
                            .store(crate::clock::monotonic_nanos(), Ordering::SeqCst);
                    }
                    self.on_air.deliver(&audible);
                }
            }
            PacketType::SyncControl => {
                if data.len() >= 0x2c {
                    // As in beat-link, "become master" also turns sync on.
                    match data[0x2b] {
                        0x01 => {
                            self.sync.deliver(&SyncCommand::BecomeMaster);
                            self.sync.deliver(&SyncCommand::SyncOn);
                        }
                        0x10 => self.sync.deliver(&SyncCommand::SyncOn),
                        0x20 => self.sync.deliver(&SyncCommand::SyncOff),
                        other => log::warn!("Unrecognized sync command 0x{other:02x}"),
                    }
                }
            }
            PacketType::MasterHandoffRequest => {
                if data.len() >= 0x28 {
                    self.master_handoff
                        .deliver(&MasterHandoff::YieldTo(data[0x21]));
                }
            }
            PacketType::MasterHandoffResponse => {
                if data.len() >= 0x2c {
                    self.master_handoff
                        .deliver(&MasterHandoff::Response(data[0x21], data[0x2b] == 1));
                }
            }
            PacketType::FaderStartCommand => {
                if data.len() >= 0x28 {
                    let mut start = BTreeSet::new();
                    let mut stop = BTreeSet::new();
                    for channel in 1..=4u8 {
                        match data[0x23 + channel as usize] {
                            0 => {
                                start.insert(channel);
                            }
                            1 => {
                                stop.insert(channel);
                            }
                            2 => {}
                            other => log::warn!(
                                "Unrecognized fader start command {other} for channel {channel}"
                            ),
                        }
                    }
                    self.fader_start.deliver(&FaderStart { start, stop });
                }
            }
            other => log::debug!("Ignoring {} packet on beat port", other.name()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::{NetworkConfig, Ports};
    use std::time::{Duration, Instant};

    /// Whether the receiver thread holding the other reference to `socket` exits.
    fn receiver_exits(socket: &Arc<UdpSocket>) -> bool {
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if Arc::strong_count(socket) == 1 {
                return true;
            }
            thread::sleep(Duration::from_millis(20));
        }
        false
    }

    #[test]
    fn a_quick_restart_retires_the_old_receiver() {
        let finder = BeatFinder::new(DeviceFinder::new(NetworkConfig {
            ports: Ports {
                announcement: 48170,
                beat: 48171,
                update: 48172,
            },
            bind_address: Ipv4Addr::LOCALHOST,
            forced_interface: None,
        }));
        finder.start().expect("start");
        let old = finder.socket.lock().clone().expect("socket");
        assert!(finder.owns(&old));
        finder.stop();
        assert!(
            !finder.owns(&old),
            "late packets on the old socket are dropped"
        );
        finder.start().expect("restart");
        let new = finder.socket.lock().clone().expect("socket");
        assert!(finder.owns(&new) && !finder.owns(&old));
        assert!(
            receiver_exits(&old),
            "the old receiver is running alongside the new one"
        );
        finder.stop();
    }
}
