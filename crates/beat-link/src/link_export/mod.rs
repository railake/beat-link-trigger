//! Link Export: sharing this computer's music collection with the players, the
//! way rekordbox's LINK mode does.
//!
//! Players see us as a rekordbox computer (device 17, or 18 when 17 is taken)
//! and can browse the collection on their screens, and we can tell a player to
//! load any track from it. Three services make that work, all read-only:
//!
//! * our **presence** on the link: the join, keep-alives and status packets, and
//!   the answers players need before they list a Link source;
//! * a **database server** players browse menus through and fetch each track's
//!   metadata, beat grid, waveforms and cues from (see [`dbserver`]);
//! * an **NFS server** players stream the audio files from (see [`nfs_server`]).
//!
//! The virtual CDJ must be online, since we share its status port (50002).
//! rekordbox must not be running on the same computer: it holds the same ports.

mod analysis;
pub mod catalog;
mod dbcodec;
mod dbserver;
mod menus;
mod nfs_server;
pub mod packets;
mod presence;

pub use catalog::{Catalog, CatalogCue, CatalogList, CatalogTrack};
pub use packets::DisplaySettings;

use crate::data::{DataReference, WaveformStyle};
use crate::device_finder::DeviceFinder;
use crate::listeners::{ListenerId, ListenerSet};
use crate::media_settings::waveform_style_from_setting;
use crate::metadata_finder::{LocalTrackSource, TrackData};
use crate::network::{self, InterfaceAddress};
use crate::packets::TrackSourceSlot;
use crate::virtual_cdj::{CompatibilityMode, VirtualCdj};
use crossbeam_channel::{unbounded, Sender};
use nfs_server::{NfsServer, Tree};
use parking_lot::{Mutex, RwLock};
use presence::{Heard, Presence};
use std::collections::{HashMap, HashSet};
use std::io;
use std::net::{Ipv4Addr, SocketAddrV4, TcpListener};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, AtomicU8, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Instant;

/// Where the service is in joining the link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkExportState {
    Stopped,
    /// Running, but no player or mixer has been heard yet.
    WaitingForPlayers,
    /// Claiming a device number.
    Joining,
    /// Players can see and load from the collection.
    Online {
        number: u8,
    },
    Failed(String),
}

impl LinkExportState {
    pub fn description(&self) -> String {
        match self {
            LinkExportState::Stopped => "Link Export is off".into(),
            LinkExportState::WaitingForPlayers => {
                "Link Export is waiting for a player to appear".into()
            }
            LinkExportState::Joining => "Link Export is joining the network".into(),
            LinkExportState::Online { number } => {
                format!("Sharing the collection with players as device {number}")
            }
            LinkExportState::Failed(why) => format!("Link Export failed: {why}"),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum LinkExportError {
    #[error("the virtual CDJ must be online to share the collection")]
    VirtualCdjOffline,
    #[error("Link Export cannot run in Opus Quad compatibility mode")]
    OpusMode,
    #[error("Link Export is not running")]
    NotRunning,
    #[error("Link Export has not joined the network yet: {0}")]
    NotOnline(String),
    #[error("track {0} is not in the shared collection")]
    UnknownTrack(u32),
    #[error("player {0} is not on the network")]
    NoSuchPlayer(u8),
    #[error("port {port} is already in use (quit rekordbox or other DJ Link software on this computer): {source}")]
    PortInUse { port: u16, source: io::Error },
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
}

/// State shared by every thread of the service.
struct Shared {
    catalog: RwLock<Arc<Catalog>>,
    tree: RwLock<Arc<Tree>>,
    generation: AtomicU32,
    number: AtomicU8,
    running: AtomicBool,
    db_port: AtomicU16,
    mount_port: AtomicU16,
    interface: RwLock<Option<InterfaceAddress>>,
    mounts: Mutex<HashMap<Ipv4Addr, Instant>>,
    greeted: Mutex<HashSet<Ipv4Addr>>,
    state: RwLock<LinkExportState>,
    state_changed: ListenerSet<LinkExportState>,
}

impl Shared {
    fn new(catalog: Catalog) -> Shared {
        let tree = Tree::build(catalog.files(), 1);
        Shared {
            catalog: RwLock::new(Arc::new(catalog)),
            tree: RwLock::new(Arc::new(tree)),
            generation: AtomicU32::new(1),
            number: AtomicU8::new(0),
            running: AtomicBool::new(false),
            db_port: AtomicU16::new(0),
            mount_port: AtomicU16::new(0),
            interface: RwLock::new(None),
            mounts: Mutex::new(HashMap::new()),
            greeted: Mutex::new(HashSet::new()),
            state: RwLock::new(LinkExportState::Stopped),
            state_changed: ListenerSet::new(),
        }
    }

    #[cfg(test)]
    fn for_tests(catalog: Catalog) -> Arc<Shared> {
        let shared = Shared::new(catalog);
        shared.running.store(true, Ordering::SeqCst);
        Arc::new(shared)
    }

    fn set_catalog(&self, catalog: Catalog) {
        // A new generation makes every file handle players hold stale (and a
        // track they are streaming fail), so keep the tree when the files are
        // the same: an identical file list builds an identical tree.
        let same_files = self.catalog.read().files().eq(catalog.files());
        if !same_files {
            let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
            let tree = Tree::build(catalog.files(), generation);
            *self.tree.write() = Arc::new(tree);
        }
        *self.catalog.write() = Arc::new(catalog);
    }

    fn catalog(&self) -> Arc<Catalog> {
        self.catalog.read().clone()
    }

    fn tree(&self) -> Arc<Tree> {
        self.tree.read().clone()
    }

    fn number(&self) -> u8 {
        self.number.load(Ordering::SeqCst)
    }

    fn set_number(&self, number: u8) {
        self.number.store(number, Ordering::SeqCst);
    }

    fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    fn db_port(&self) -> u16 {
        self.db_port.load(Ordering::SeqCst)
    }

    fn mount_port(&self) -> u16 {
        self.mount_port.load(Ordering::SeqCst)
    }

    fn computer_name(&self) -> String {
        let name = self.catalog.read().computer_name.clone();
        if name.is_empty() {
            "Beat Link Trigger".to_owned()
        } else {
            name
        }
    }

    /// Whether an address is on the DJ Link network (always, before we know it).
    fn on_our_network(&self, host: Ipv4Addr) -> bool {
        self.interface.read().as_ref().map_or(true, |i| {
            crate::util::same_network(i.prefix_length, i.address, host)
        })
    }

    /// The host group our export is offered to, as `address/netmask`.
    fn export_group(&self) -> String {
        match self.interface.read().as_ref() {
            Some(i) => {
                let mask = u32::MAX
                    .checked_shl(32 - u32::from(i.prefix_length.min(32)))
                    .unwrap_or(0);
                let network = Ipv4Addr::from(u32::from(i.address) & mask);
                format!("{network}/{}", Ipv4Addr::from(mask))
            }
            None => "0.0.0.0/0.0.0.0".to_owned(),
        }
    }

    fn note_mount(&self, host: Ipv4Addr) {
        self.mounts.lock().insert(host, Instant::now());
    }

    fn note_unmount(&self, host: Ipv4Addr) {
        self.mounts.lock().remove(&host);
    }

    /// True the first time a player's status is heard (so we greet it once).
    fn first_status_from(&self, host: Ipv4Addr) -> bool {
        self.greeted.lock().insert(host)
    }

    fn set_state(&self, state: LinkExportState) {
        let changed = {
            let mut current = self.state.write();
            let changed = *current != state;
            *current = state.clone();
            changed
        };
        if changed {
            self.state_changed.deliver(&state);
        }
    }
}

struct Runtime {
    threads: Vec<JoinHandle<()>>,
    announce_listener: ListenerId,
    status_listener: ListenerId,
}

/// The Link Export service. See the [module documentation](self).
pub struct LinkExport {
    device_finder: Arc<DeviceFinder>,
    virtual_cdj: Arc<VirtualCdj>,
    shared: Arc<Shared>,
    runtime: Mutex<Option<Runtime>>,
}

impl LinkExport {
    pub fn new(device_finder: Arc<DeviceFinder>, virtual_cdj: Arc<VirtualCdj>) -> Arc<LinkExport> {
        Arc::new(LinkExport {
            device_finder,
            virtual_cdj,
            shared: Arc::new(Shared::new(Catalog::default())),
            runtime: Mutex::new(None),
        })
    }

    /// Replace the collection being shared. Players browsing the old one see
    /// the new one on their next request.
    pub fn set_catalog(&self, catalog: Catalog) {
        self.shared.set_catalog(catalog);
    }

    pub fn catalog(&self) -> Arc<Catalog> {
        self.shared.catalog()
    }

    /// Called with each new state.
    pub fn state_changed(&self) -> &ListenerSet<LinkExportState> {
        &self.shared.state_changed
    }

    pub fn state(&self) -> LinkExportState {
        self.shared.state.read().clone()
    }

    pub fn is_running(&self) -> bool {
        self.shared.is_running()
    }

    /// Our device number once we have joined the link.
    pub fn device_number(&self) -> Option<u8> {
        Some(self.shared.number()).filter(|&n| n != 0)
    }

    /// Whether a player has mounted the collection (and so can load from it).
    pub fn has_mounted(&self, player: u8) -> bool {
        self.device_finder
            .latest_announcement_from(player)
            .is_some_and(|a| self.shared.mounts.lock().contains_key(&a.address))
    }

    /// Start sharing. Needs the virtual CDJ online; returns once the sockets
    /// are bound, while the join carries on in the background.
    pub fn start(&self) -> Result<(), LinkExportError> {
        let mut runtime = self.runtime.lock();
        if runtime.is_some() {
            return Ok(());
        }
        if !self.virtual_cdj.is_running() {
            return Err(LinkExportError::VirtualCdjOffline);
        }
        if self.virtual_cdj.mode() == CompatibilityMode::OpusLighting {
            return Err(LinkExportError::OpusMode);
        }
        let interface = self
            .virtual_cdj
            .interface()
            .ok_or(LinkExportError::VirtualCdjOffline)?;
        let address = interface.address;
        let bind_tcp = |port: u16| {
            TcpListener::bind(SocketAddrV4::new(address, port))
                .map_err(|source| LinkExportError::PortInUse { port, source })
        };
        let bind_udp = |port: u16| {
            network::bind_udp(SocketAddrV4::new(address, port))
                .map_err(|source| LinkExportError::PortInUse { port, source })
        };
        let port_query = bind_tcp(dbserver::PORT_QUERY_PORT)?;
        let database = bind_tcp(0)?;
        let portmap = bind_udp(nfs_server::PORTMAP_PORT)?;
        let mount = bind_udp(0)?;
        let nfs = bind_udp(nfs_server::NFS_PORT)?;
        let sender = bind_udp(0)?;
        for socket in [&portmap, &mount, &nfs, &sender] {
            if let Err(e) = network::pin_to_interface(socket, &interface) {
                log::warn!(
                    "Link Export: unable to pin a socket to {}: {e}",
                    interface.interface_name
                );
            }
        }

        let shared = &self.shared;
        shared
            .db_port
            .store(database.local_addr()?.port(), Ordering::SeqCst);
        shared
            .mount_port
            .store(mount.local_addr()?.port(), Ordering::SeqCst);
        *shared.interface.write() = Some(interface.clone());
        shared.mounts.lock().clear();
        shared.greeted.lock().clear();
        shared.set_number(0);
        shared.running.store(true, Ordering::SeqCst);

        let (announce_tx, announce_rx) = unbounded::<Heard>();
        let (status_tx, status_rx) = unbounded::<Heard>();
        let announce_listener = self.device_finder.raw_packet.add(forward(announce_tx));
        let status_listener = self.virtual_cdj.raw_packet.add(forward(status_tx));

        let presence = Arc::new(Presence {
            shared: shared.clone(),
            device_finder: self.device_finder.clone(),
            virtual_cdj: self.virtual_cdj.clone(),
            interface,
            sender,
        });
        let nfs_server = Arc::new(NfsServer::new(shared.clone()));
        let mut threads = Vec::new();
        let mut spawn = |name: &str, f: Box<dyn FnOnce() + Send>| -> io::Result<()> {
            threads.push(
                thread::Builder::new()
                    .name(format!("beat-link Link Export {name}"))
                    .spawn(f)?,
            );
            Ok(())
        };
        let started = (|| -> io::Result<()> {
            let (p, s) = (presence.clone(), shared.clone());
            spawn(
                "announcer",
                Box::new(move || presence::run_announcer(p, announce_rx)),
            )?;
            let p = presence.clone();
            spawn(
                "status",
                Box::new(move || presence::run_status(p, status_rx)),
            )?;
            spawn(
                "port query",
                Box::new(move || {
                    dbserver::accept_loop(port_query, s, "port query", dbserver::serve_port_query)
                }),
            )?;
            let s = shared.clone();
            spawn(
                "database",
                Box::new(move || {
                    dbserver::accept_loop(database, s, "database", dbserver::serve_database)
                }),
            )?;
            for (name, socket) in [("portmap", portmap), ("mount", mount), ("nfs", nfs)] {
                let (server, s) = (nfs_server.clone(), shared.clone());
                spawn(name, Box::new(move || nfs_server::serve(socket, server, s)))?;
            }
            Ok(())
        })();
        *runtime = Some(Runtime {
            threads,
            announce_listener,
            status_listener,
        });
        drop(runtime);
        if let Err(e) = started {
            self.stop();
            return Err(e.into());
        }
        log::info!("Link Export started on {address}");
        Ok(())
    }

    /// Stop sharing and leave the link.
    pub fn stop(&self) {
        let Some(runtime) = self.runtime.lock().take() else {
            return;
        };
        self.shared.running.store(false, Ordering::SeqCst);
        self.device_finder
            .raw_packet
            .remove(runtime.announce_listener);
        self.virtual_cdj.raw_packet.remove(runtime.status_listener);
        for thread in runtime.threads {
            let _ = thread.join();
        }
        self.shared.set_number(0);
        self.shared.mounts.lock().clear();
        *self.shared.interface.write() = None;
        self.shared.set_state(LinkExportState::Stopped);
        log::info!("Link Export stopped");
    }

    /// Tell a player to load a track from the shared collection.
    pub fn load_track(&self, player: u8, track_id: u32) -> Result<(), LinkExportError> {
        if !self.is_running() {
            return Err(LinkExportError::NotRunning);
        }
        let ours = self
            .device_number()
            .ok_or_else(|| LinkExportError::NotOnline(self.state().description()))?;
        if self.catalog().track(track_id).is_none() {
            return Err(LinkExportError::UnknownTrack(track_id));
        }
        let target = self
            .device_finder
            .latest_announcement_from(player)
            .ok_or(LinkExportError::NoSuchPlayer(player))?;
        let packet = packets::load_track(ours, player, track_id);
        let port = self.device_finder.config().ports.update;
        self.virtual_cdj
            .send_from_update_port(&packet, SocketAddrV4::new(target.address, port))?;
        Ok(())
    }

    /// The waveform style players were told to draw in.
    fn preferred_style(&self) -> WaveformStyle {
        waveform_style_from_setting(self.catalog().settings.waveform_color)
            .unwrap_or(WaveformStyle::Rgb)
    }
}

impl LocalTrackSource for LinkExport {
    fn serves(&self, player: u8, slot: TrackSourceSlot) -> bool {
        self.device_number() == Some(player) && slot == TrackSourceSlot::Collection
    }

    fn track_data(&self, reference: &DataReference) -> Option<TrackData> {
        let catalog = self.catalog();
        let track = catalog.track(reference.rekordbox_id)?;
        let analysis = track
            .analysis
            .as_deref()
            .map(analysis::Analysis::load)
            .unwrap_or_default();
        Some(analysis::track_data(
            track,
            catalog.ids(track.id),
            &analysis,
            *reference,
            self.preferred_style(),
        ))
    }
}

impl Drop for LinkExport {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A listener that passes DJ Link packets on to a presence thread.
fn forward(tx: Sender<Heard>) -> impl Fn(&network::RawPacket) + Send + Sync + 'static {
    move |raw: &network::RawPacket| {
        if packets::kind_of(&raw.bytes).is_some() {
            let _ = tx.send(Heard {
                from: raw.address,
                bytes: raw.bytes.clone(),
            });
        }
    }
}
