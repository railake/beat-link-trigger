//! Watches for tracks being loaded and retrieves everything we can learn about them
//! from the dbserver of the player they were loaded from. This merges beat-link's
//! `MetadataFinder`, `BeatGridFinder`, `WaveformFinder`, `ArtFinder`,
//! `AnalysisTagFinder` and `SignatureFinder` into one component that produces a
//! single [`TrackData`] per loaded track.
//!
//! When working with an Opus Quad (which has no dbserver), track data comes from the
//! metadata archives attached to the virtual CDJ instead, as `OpusProvider` does in Java.

use crate::data::{
    compute_track_signature, fourcc_protocol_number, AnlzSection, BeatGrid, CueList, DataReference,
    SongStructure, TrackMetadata, TrackSourceSlotKey, WaveformDetail, WaveformPreview,
    WaveformStyle,
};
use crate::dbserver::{kind, query_db_server_port, Client, Field, MenuIdentifier};
use crate::device_finder::DeviceFinder;
use crate::listeners::ListenerSet;
use crate::packets::{CdjStatus, DeviceAnnouncement, DeviceUpdate, TrackSourceSlot, TrackType};
use crate::virtual_cdj::VirtualCdj;
use parking_lot::{Mutex, RwLock};
use std::collections::{HashMap, HashSet};
use std::io;
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::thread;
use std::time::{Duration, Instant};

/// How long after a failed fetch to ask again; doubled after each further failure.
const RETRY_DELAY: Duration = Duration::from_secs(2);
/// The longest we wait between attempts.
const MAX_RETRY_DELAY: Duration = Duration::from_secs(32);

/// The wait before the next attempt at a fetch that has failed `failures` times.
fn retry_delay(failures: u32) -> Duration {
    RETRY_DELAY
        .saturating_mul(1 << failures.saturating_sub(1).min(5))
        .min(MAX_RETRY_DELAY)
}

/// Whether a failed fetch is worth trying again: not when nothing could ever
/// describe the track (no archive has it, or the player has no dbserver).
fn worth_retrying(e: &io::Error) -> bool {
    !matches!(
        e.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::Unsupported
    )
}

/// Marks a track as being fetched until dropped, even if the fetch panics.
struct InFlight<'a> {
    finder: &'a MetadataFinder,
    reference: DataReference,
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.finder.in_flight.lock().remove(&self.reference);
    }
}

/// Everything we have learned about a track.
#[derive(Debug, Clone, Default)]
pub struct TrackData {
    pub reference: Option<DataReference>,
    pub metadata: Option<TrackMetadata>,
    pub beat_grid: Option<Arc<BeatGrid>>,
    pub cue_list: Option<CueList>,
    pub preview: Option<WaveformPreview>,
    pub detail: Option<WaveformDetail>,
    /// The overview waveform in the styles other than `preview`'s, since players
    /// can be set to show any of them (see [`TrackData::preview_in`]).
    pub alternate_previews: Vec<WaveformPreview>,
    /// The detail waveform in the styles other than `detail`'s (see
    /// [`TrackData::detail_in`]).
    pub alternate_details: Vec<WaveformDetail>,
    /// RGB waveform detail entries (PWV5), used for signatures.
    pub color_detail: Option<Vec<u8>>,
    pub song_structure: Option<SongStructure>,
    /// Album art (normally JPEG bytes).
    pub artwork: Option<Vec<u8>>,
    pub signature: Option<String>,
}

impl TrackData {
    /// The overview waveform for a player set to show `style`: that style if we
    /// have it, otherwise the closest one we do have.
    pub fn preview_in(&self, style: WaveformStyle) -> Option<&WaveformPreview> {
        style.fallback_order().into_iter().find_map(|s| {
            self.preview
                .iter()
                .chain(&self.alternate_previews)
                .find(|p| p.style == s)
        })
    }

    /// The detail waveform for a player set to show `style`: that style if we have
    /// it, otherwise the closest one we do have.
    pub fn detail_in(&self, style: WaveformStyle) -> Option<&WaveformDetail> {
        style.fallback_order().into_iter().find_map(|s| {
            self.detail
                .iter()
                .chain(&self.alternate_details)
                .find(|d| d.style == s)
        })
    }

    /// Compute the signature if we have everything required.
    pub fn compute_signature(&self) -> Option<String> {
        let md = self.metadata.as_ref()?;
        let grid = self.beat_grid.as_ref()?;
        let detail = self.color_detail.as_ref()?;
        Some(compute_track_signature(
            &md.title,
            md.artist.as_ref().map(|a| a.label.as_str()),
            md.duration,
            detail,
            grid,
        ))
    }
}

/// Reports that the track loaded on a player changed (or new data arrived for it).
#[derive(Debug, Clone)]
pub struct TrackUpdate {
    pub player: u8,
    pub data: Option<Arc<TrackData>>,
}

/// Retrieves and caches track data.
pub struct MetadataFinder {
    me: Weak<MetadataFinder>,
    device_finder: Arc<DeviceFinder>,
    virtual_cdj: Arc<VirtualCdj>,
    running: AtomicBool,
    passive: AtomicBool,
    loaded: RwLock<HashMap<u8, DataReference>>,
    cache: RwLock<HashMap<DataReference, Arc<TrackData>>>,
    in_flight: Mutex<HashSet<DataReference>>,
    /// Cached tracks whose media has since been removed while a deck still had
    /// them loaded; fetched afresh the next time a deck loads them.
    stale: Mutex<HashSet<DataReference>>,
    /// Tracks whose fetch failed: when to ask again, and how many times it failed.
    retries: Mutex<HashMap<DataReference, (Instant, u32)>>,
    ports: Mutex<HashMap<Ipv4Addr, u16>>,
    player_locks: Mutex<HashMap<u8, Arc<Mutex<()>>>>,
    /// Socket timeout for dbserver connections.
    pub timeout: Mutex<Duration>,
    /// Delivered when a player's loaded track (or what we know about it) changes.
    pub track_update: ListenerSet<TrackUpdate>,
    /// Describes tracks players load from a source on this computer (Link Export).
    local_source: RwLock<Option<Arc<dyn LocalTrackSource>>>,
}

/// A source of track data on this computer, such as the collection shared with
/// [`LinkExport`](crate::link_export::LinkExport). Tracks players load from it
/// are described by it directly rather than asked of a database server.
pub trait LocalTrackSource: Send + Sync {
    /// Whether tracks a player loaded from this device and slot come from us.
    fn serves(&self, player: u8, slot: TrackSourceSlot) -> bool;
    /// Everything we know about one of our tracks.
    fn track_data(&self, reference: &DataReference) -> Option<TrackData>;
}

impl MetadataFinder {
    /// Describe tracks loaded from a source on this computer with it (or stop, with `None`).
    pub fn set_local_source(&self, source: Option<Arc<dyn LocalTrackSource>>) {
        *self.local_source.write() = source;
    }

    pub fn new(device_finder: Arc<DeviceFinder>, virtual_cdj: Arc<VirtualCdj>) -> Arc<Self> {
        let finder = Arc::new_cyclic(|me| MetadataFinder {
            me: me.clone(),
            device_finder: device_finder.clone(),
            virtual_cdj: virtual_cdj.clone(),
            running: AtomicBool::new(false),
            passive: AtomicBool::new(false),
            loaded: RwLock::new(HashMap::new()),
            cache: RwLock::new(HashMap::new()),
            in_flight: Mutex::new(HashSet::new()),
            stale: Mutex::new(HashSet::new()),
            retries: Mutex::new(HashMap::new()),
            ports: Mutex::new(HashMap::new()),
            player_locks: Mutex::new(HashMap::new()),
            timeout: Mutex::new(Duration::from_secs(10)),
            track_update: ListenerSet::new(),
            local_source: RwLock::new(None),
        });
        let w = finder.me.clone();
        virtual_cdj.update.add(move |u: &DeviceUpdate| {
            if let (Some(f), DeviceUpdate::Cdj(s)) = (w.upgrade(), u) {
                if f.is_running() {
                    f.handle_status(s);
                }
            }
        });
        let w = finder.me.clone();
        virtual_cdj.archives().changed.add(move |slot: &u8| {
            if let Some(f) = w.upgrade() {
                f.handle_archive_changed(*slot);
            }
        });
        let w = finder.me.clone();
        device_finder
            .device_lost
            .add(move |a: &DeviceAnnouncement| {
                if let Some(f) = w.upgrade() {
                    f.handle_device_lost(a);
                }
            });
        finder
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }
    pub fn start(&self) {
        self.running.store(true, Ordering::SeqCst);
    }
    pub fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
        let players: Vec<u8> = self.loaded.write().drain().map(|(k, _)| k).collect();
        for p in players {
            self.track_update.deliver(&TrackUpdate {
                player: p,
                data: None,
            });
        }
    }
    /// In passive mode we never query players; only cached or supplied data is used.
    pub fn set_passive(&self, passive: bool) {
        self.passive.store(passive, Ordering::SeqCst);
    }
    pub fn is_passive(&self) -> bool {
        self.passive.load(Ordering::SeqCst)
    }

    /// Everything known about the track loaded on a player.
    pub fn latest_track_data(&self, player: u8) -> Option<Arc<TrackData>> {
        let reference = *self.loaded.read().get(&player)?;
        self.cache.read().get(&reference).cloned()
    }

    /// The track currently loaded on a player.
    pub fn loaded_reference(&self, player: u8) -> Option<DataReference> {
        self.loaded.read().get(&player).copied()
    }

    /// Players and the tracks loaded on them.
    pub fn loaded_tracks(&self) -> HashMap<u8, DataReference> {
        self.loaded.read().clone()
    }

    /// Supply track data obtained elsewhere (e.g. a simulator or a show file).
    pub fn insert_track_data(&self, reference: DataReference, data: TrackData) {
        let data = Arc::new(data);
        self.cache.write().insert(reference, data.clone());
        self.notify_players_of(reference, data);
    }

    fn notify_players_of(&self, reference: DataReference, data: Arc<TrackData>) {
        let players: Vec<u8> = self
            .loaded
            .read()
            .iter()
            .filter(|(_, r)| **r == reference)
            .map(|(p, _)| *p)
            .collect();
        for player in players {
            self.track_update.deliver(&TrackUpdate {
                player,
                data: Some(data.clone()),
            });
        }
    }

    fn handle_device_lost(&self, a: &DeviceAnnouncement) {
        let removed = self.loaded.write().remove(&a.number).is_some();
        if removed {
            self.track_update.deliver(&TrackUpdate {
                player: a.number,
                data: None,
            });
        }
        // Tracks loaded from the lost player's media are gone too.
        let orphaned: Vec<u8> = self
            .loaded
            .read()
            .iter()
            .filter(|(_, r)| r.player == a.number)
            .map(|(p, _)| *p)
            .collect();
        for p in orphaned {
            self.loaded.write().remove(&p);
            self.track_update.deliver(&TrackUpdate {
                player: p,
                data: None,
            });
        }
        self.cache.write().retain(|r, _| r.player != a.number);
        self.ports.lock().remove(&a.address);
    }

    /// An archive was attached to or removed from an Opus Quad USB slot: forget what we
    /// knew about tracks from that slot so they are looked up again.
    fn handle_archive_changed(&self, slot: u8) {
        self.cache.write().retain(|r, _| r.player != slot);
        let affected: Vec<u8> = self
            .loaded
            .read()
            .iter()
            .filter(|(_, r)| r.player == slot)
            .map(|(p, _)| *p)
            .collect();
        for p in affected {
            self.loaded.write().remove(&p);
            self.track_update.deliver(&TrackUpdate {
                player: p,
                data: None,
            });
        }
    }

    fn handle_status(&self, status: &CdjStatus) {
        self.forget_removed_media(status);
        let player = status.device_number();
        let has_track = status.rekordbox_id != 0
            && status.track_source_player != 0
            && matches!(
                status.track_type,
                TrackType::Rekordbox
                    | TrackType::Unanalyzed
                    | TrackType::Streaming
                    | TrackType::CdDigitalAudio
            );
        if !has_track {
            if self.loaded.write().remove(&player).is_some() {
                self.track_update
                    .deliver(&TrackUpdate { player, data: None });
            }
            return;
        }
        let reference = DataReference::new(
            status.track_source_player,
            status.track_source_slot,
            status.rekordbox_id,
            status.track_type,
        );
        let previous = self.loaded.write().insert(player, reference);
        // A track still loaded is asked about again only when an earlier fetch
        // failed and its retry is due (Java asks on every status until it has it).
        let retrying = previous == Some(reference);
        if retrying && !self.take_due_retry(reference, Instant::now()) {
            return;
        }
        if self.stale.lock().remove(&reference) {
            self.cache.write().remove(&reference);
        }
        if let Some(data) = self.cache.read().get(&reference).cloned() {
            self.track_update.deliver(&TrackUpdate {
                player,
                data: Some(data),
            });
            return;
        }
        if !retrying {
            self.track_update
                .deliver(&TrackUpdate { player, data: None });
        }
        if self.is_passive() && !self.virtual_cdj.archives().is_active() {
            return;
        }
        if !self.in_flight.lock().insert(reference) {
            return;
        }
        let w = self.me.clone();
        thread::Builder::new()
            .name(format!(
                "beat-link metadata fetch {}",
                reference.rekordbox_id
            ))
            .spawn(move || {
                if let Some(f) = w.upgrade() {
                    let result = {
                        let _in_flight = InFlight {
                            finder: &f,
                            reference,
                        };
                        f.fetch_from_best_source(reference)
                    };
                    match result {
                        Ok(data) => {
                            f.retries.lock().remove(&reference);
                            let data = Arc::new(data);
                            f.cache.write().insert(reference, data.clone());
                            f.notify_players_of(reference, data);
                        }
                        Err(e) => {
                            log::warn!("Unable to retrieve metadata for {reference:?}: {e}");
                            if worth_retrying(&e) {
                                f.schedule_retry(reference, Instant::now());
                            }
                        }
                    }
                }
            })
            .ok();
    }

    /// Note that fetching a track failed, so a later status asks again after a
    /// delay that grows with each failure.
    fn schedule_retry(&self, reference: DataReference, now: Instant) {
        let mut retries = self.retries.lock();
        let failures = retries.get(&reference).map_or(0, |(_, f)| *f) + 1;
        retries.insert(reference, (now + retry_delay(failures), failures));
    }

    /// Whether a failed fetch should be tried again now. Claims the attempt, so
    /// statuses arriving while it runs do not start another.
    fn take_due_retry(&self, reference: DataReference, now: Instant) -> bool {
        let mut retries = self.retries.lock();
        match retries.get_mut(&reference) {
            Some((due, failures)) if now >= *due => {
                *due = now + retry_delay(*failures);
                true
            }
            _ => false,
        }
    }

    /// Players report their own USB and SD slots in every status. Once one is
    /// emptied, what we cached from it describes media that is gone, and the
    /// next media's rekordbox ids start from 1 again. Forget it, except for
    /// tracks still loaded on a deck (players keep playing them from memory):
    /// those are marked stale, and fetched afresh the next time they are loaded.
    fn forget_removed_media(&self, status: &CdjStatus) {
        if self.virtual_cdj.archives().is_active() {
            return; // Opus Quad decks have no media of their own; archives cover this.
        }
        let owner = status.device_number();
        let mut removed: Vec<TrackSourceSlotKey> = Vec::new();
        if status.is_local_usb_empty() || status.is_local_usb_unloading() {
            removed.push(TrackSourceSlot::UsbSlot.into());
        }
        if status.is_local_sd_empty() || status.is_local_sd_unloading() {
            removed.push(TrackSourceSlot::SdSlot.into());
        }
        let gone = |r: &DataReference| r.player == owner && removed.contains(&r.slot);
        if removed.is_empty() || !self.cache.read().keys().any(gone) {
            return;
        }
        let loaded: HashSet<DataReference> = self.loaded.read().values().copied().collect();
        let mut stale = self.stale.lock();
        self.cache.write().retain(|r, _| {
            if !gone(r) {
                true
            } else if loaded.contains(r) {
                stale.insert(*r);
                true
            } else {
                false
            }
        });
    }

    /// Get track data from an attached metadata archive when working with an Opus Quad,
    /// otherwise from the source player's dbserver.
    pub fn fetch_from_best_source(&self, r: DataReference) -> io::Result<TrackData> {
        let local = self.local_source.read().clone();
        if let Some(source) = local.filter(|s| s.serves(r.player, r.slot())) {
            return source.track_data(&r).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("Track {} is not in the shared collection", r.rekordbox_id),
                )
            });
        }
        let archives = self.virtual_cdj.archives();
        if archives.is_active() {
            return archives.track_data(&r).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!(
                        "No metadata archive attached for USB {} has track {}",
                        r.player, r.rekordbox_id
                    ),
                )
            });
        }
        if self
            .device_finder
            .latest_announcement_from(r.player)
            .is_some_and(|a| a.is_opus_quad())
        {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "The Opus Quad has no dbserver; attach metadata archives to get track data",
            ));
        }
        if self.is_passive() {
            return Err(io::Error::other("In passive mode; not querying players"));
        }
        self.fetch(r)
    }

    fn db_port(&self, address: Ipv4Addr) -> io::Result<u16> {
        if let Some(p) = self.ports.lock().get(&address) {
            return Ok(*p);
        }
        let timeout = *self.timeout.lock();
        let mut last = io::Error::other("no attempt");
        for _ in 0..3 {
            match query_db_server_port(address, timeout) {
                Ok(port) => {
                    self.ports.lock().insert(address, port);
                    return Ok(port);
                }
                Err(e) => {
                    last = e;
                    thread::sleep(Duration::from_millis(500));
                }
            }
        }
        Err(last)
    }

    /// Pick a player number to pose as when querying `target`, following beat-link's
    /// `ConnectionManager.chooseAskingPlayerNumber`.
    pub fn choose_asking_player_number(&self, target: &DeviceAnnouncement) -> Option<u8> {
        let fake = self.virtual_cdj.device_number();
        if fake > 4 && !self.device_finder.is_device_metadata_limited(target) {
            return Some(target.number);
        }
        if target.number > 15 || (1..=4).contains(&fake) {
            return Some(fake);
        }
        for candidate in self.device_finder.current_devices() {
            let n = candidate.number;
            if n != target.number && (1..=4).contains(&n) {
                if let Some(status) = self.virtual_cdj.latest_cdj_status(n) {
                    if status.track_source_player != target.number {
                        return Some(n);
                    }
                }
            }
        }
        None
    }

    /// Open a dbserver connection to a player.
    pub fn connect(&self, player: u8) -> io::Result<Client> {
        let announcement = self
            .device_finder
            .latest_announcement_from(player)
            .ok_or_else(|| {
                // Not NotFound: the player may only have missed a keep-alive, so the
                // fetch is worth retrying (NotFound means nothing could ever answer).
                io::Error::new(
                    io::ErrorKind::NotConnected,
                    format!("player {player} not found"),
                )
            })?;
        let port = self.db_port(announcement.address)?;
        let posing = self
            .choose_asking_player_number(&announcement)
            .ok_or_else(|| {
                io::Error::other(format!(
                    "No player number available to query player {player}"
                ))
            })?;
        Client::connect(
            announcement.address,
            port,
            player,
            posing,
            *self.timeout.lock(),
        )
    }

    pub(crate) fn player_lock(&self, player: u8) -> Arc<Mutex<()>> {
        self.player_locks
            .lock()
            .entry(player)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    /// Fetch everything about a track from its source player.
    pub fn fetch(&self, r: DataReference) -> io::Result<TrackData> {
        let lock = self.player_lock(r.player);
        let _guard = lock.lock();
        let mut client = self.connect(r.player)?;
        let slot = r.slot();
        let track_type = r.track_type();
        let mut data = TrackData {
            reference: Some(r),
            ..Default::default()
        };

        let request = if matches!(track_type, TrackType::Rekordbox | TrackType::Streaming) {
            kind::REKORDBOX_METADATA_REQ
        } else {
            kind::UNANALYZED_METADATA_REQ
        };
        let available = client.menu_request(
            request,
            MenuIdentifier::MainMenu,
            slot,
            track_type,
            vec![Field::number(r.rekordbox_id)],
        )?;
        let items = client.render_all(MenuIdentifier::MainMenu, slot, track_type, &available)?;
        let mut metadata = TrackMetadata::from_menu_items(&items);

        if track_type == TrackType::Rekordbox {
            data.cue_list = fetch_cue_list(&mut client, r.rekordbox_id, slot).unwrap_or_else(|e| {
                log::debug!("No cue list: {e}");
                None
            });
            metadata.cue_list = data.cue_list.clone();

            let rmst = client.rmst(MenuIdentifier::Data, slot, track_type);
            // A lost connection must fail the fetch (so it is retried) rather than
            // cache the track without a beat grid for good. A player that answers
            // with something else simply has no grid for it.
            let m = client.simple_request(
                kind::BEAT_GRID_REQ,
                None,
                vec![rmst, Field::number(r.rekordbox_id)],
            )?;
            if m.kind == kind::BEAT_GRID {
                if let Some(b) = m.binary_arg(3) {
                    data.beat_grid = Some(Arc::new(BeatGrid::from_dbserver(b)));
                }
            }
            let rmst = client.rmst(MenuIdentifier::Data, slot, track_type);
            if let Ok(m) = client.simple_request(
                kind::WAVE_PREVIEW_REQ,
                None,
                vec![
                    rmst,
                    Field::number(1),
                    Field::number(r.rekordbox_id),
                    Field::number(0),
                ],
            ) {
                if m.kind == kind::WAVE_PREVIEW {
                    if let Some(b) = m.binary_arg(3) {
                        data.preview = Some(WaveformPreview::blue(b.to_vec()));
                    }
                }
            }
            let rmst = client.rmst(MenuIdentifier::MainMenu, slot, track_type);
            if let Ok(m) = client.simple_request(
                kind::WAVE_DETAIL_REQ,
                None,
                vec![rmst, Field::number(r.rekordbox_id), Field::number(0)],
            ) {
                if m.kind == kind::WAVE_DETAIL {
                    if let Some(b) = m.binary_arg(3) {
                        let skip = WaveformDetail::LEADING_DBSERVER_JUNK_BYTES.min(b.len());
                        data.detail = Some(WaveformDetail {
                            style: WaveformStyle::Blue,
                            data: b[skip..].to_vec(),
                        });
                    }
                }
            }
            if let Some(section) = fetch_anlz_tag(&mut client, r.rekordbox_id, slot, ".EXT", "PWV5")
            {
                data.color_detail = section.waveform_entries();
            }
            fetch_alternate_waveforms(&mut client, r.rekordbox_id, slot, &mut data);
            if let Some(section) = fetch_anlz_tag(&mut client, r.rekordbox_id, slot, ".EXT", "PSSI")
            {
                data.song_structure = SongStructure::from_pssi(&section.body);
            }
        }
        if metadata.artwork_id != 0 {
            let rmst = client.rmst(MenuIdentifier::Data, slot, track_type);
            if let Ok(m) = client.simple_request(
                kind::ALBUM_ART_REQ,
                None,
                vec![rmst, Field::number(metadata.artwork_id)],
            ) {
                if m.kind == kind::ALBUM_ART {
                    data.artwork = m
                        .binary_arg(3)
                        .map(|b| b.to_vec())
                        .filter(|b| !b.is_empty());
                }
            }
        }
        data.metadata = Some(metadata);
        data.signature = data.compute_signature();
        Ok(data)
    }
}

fn fetch_cue_list(
    client: &mut Client,
    id: u32,
    slot: TrackSourceSlot,
) -> io::Result<Option<CueList>> {
    let rmst = client.rmst(MenuIdentifier::Data, slot, TrackType::Rekordbox);
    let m = client.simple_request(
        kind::CUE_LIST_EXT_REQ,
        None,
        vec![rmst, Field::number(id), Field::number(0)],
    )?;
    if m.kind == kind::CUE_LIST_EXT {
        return Ok(Some(CueList::from_nxs2_message(&m)));
    }
    let rmst = client.rmst(MenuIdentifier::Data, slot, TrackType::Rekordbox);
    let m = client.simple_request(kind::CUE_LIST_REQ, None, vec![rmst, Field::number(id)])?;
    if m.kind == kind::CUE_LIST {
        return Ok(Some(CueList::from_nexus_message(&m)));
    }
    Ok(None)
}

/// Fetch the RGB (nexus 2 onwards) and three-band (CDJ-3000 onwards) waveforms,
/// which players can be set to show in place of the blue ones the dbserver serves
/// directly. Reuses the RGB detail entries already fetched for the signature.
fn fetch_alternate_waveforms(
    client: &mut Client,
    id: u32,
    slot: TrackSourceSlot,
    data: &mut TrackData,
) {
    let mut entries = |extension: &str, tag: &str| {
        fetch_anlz_tag(client, id, slot, extension, tag)
            .and_then(|s| s.waveform_entries())
            .filter(|e| !e.is_empty())
    };
    let rgb_preview = entries(".EXT", "PWV4");
    let three_band_preview = entries(".2EX", "PWV6");
    let three_band_detail = entries(".2EX", "PWV7");
    let previews = [
        (WaveformStyle::Rgb, rgb_preview),
        (WaveformStyle::ThreeBand, three_band_preview),
    ];
    data.alternate_previews.extend(
        previews
            .into_iter()
            .filter_map(|(style, d)| Some(WaveformPreview { style, data: d? })),
    );
    let rgb_detail = data.color_detail.clone().filter(|e| !e.is_empty());
    let details = [
        (WaveformStyle::Rgb, rgb_detail),
        (WaveformStyle::ThreeBand, three_band_detail),
    ];
    data.alternate_details.extend(
        details
            .into_iter()
            .filter_map(|(style, d)| Some(WaveformDetail { style, data: d? })),
    );
}

fn fetch_anlz_tag(
    client: &mut Client,
    id: u32,
    slot: TrackSourceSlot,
    extension: &str,
    tag: &str,
) -> Option<AnlzSection> {
    let rmst = client.rmst(MenuIdentifier::MainMenu, slot, TrackType::Rekordbox);
    let ext = extension.trim_start_matches('.');
    let m = client
        .simple_request(
            kind::ANLZ_TAG_REQ,
            None,
            vec![
                rmst,
                Field::number(id),
                Field::number(fourcc_protocol_number(tag)),
                Field::number(fourcc_protocol_number(ext)),
            ],
        )
        .ok()?;
    if m.kind != kind::ANLZ_TAG {
        return None;
    }
    let bytes = m.binary_arg(3)?;
    if bytes.len() <= 4 {
        return None;
    }
    // Skip the length so we are at the four-character tag identifier.
    AnlzSection::parse(&bytes[4..]).map(|(s, _)| s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::beat_finder::BeatFinder;
    use crate::network::NetworkConfig;
    use crate::packets::CdjStatusBuilder;
    use std::panic::{catch_unwind, AssertUnwindSafe};

    /// A finder that never asks players for anything (passive, no sockets bound).
    fn finder() -> Arc<MetadataFinder> {
        let device_finder = DeviceFinder::new(NetworkConfig::default());
        let beat_finder = BeatFinder::new(device_finder.clone());
        let virtual_cdj = VirtualCdj::new(device_finder.clone(), beat_finder);
        let finder = MetadataFinder::new(device_finder, virtual_cdj);
        finder.set_passive(true);
        finder
    }

    fn usb_track(player: u8, id: u32) -> DataReference {
        DataReference::new(player, TrackSourceSlot::UsbSlot, id, TrackType::Rekordbox)
    }

    /// A status from `player`, playing `track` (or nothing), with its own USB slot
    /// in the given state (0 loaded, 4 empty).
    fn status(player: u8, track: Option<DataReference>, usb_state: u8) -> CdjStatus {
        let mut builder = CdjStatusBuilder {
            device_number: player,
            ..Default::default()
        };
        if let Some(r) = track {
            builder.track_source_player = r.player;
            builder.track_source_slot = TrackSourceSlot::UsbSlot;
            builder.track_type = TrackType::Rekordbox;
            builder.rekordbox_id = r.rekordbox_id;
        }
        let mut status = builder.build();
        status.header.bytes[CdjStatus::LOCAL_USB_STATE] = usb_state;
        status
    }

    #[test]
    fn ejecting_usb_forgets_its_tracks_but_keeps_loaded_ones_until_reloaded() {
        let f = finder();
        let playing = usb_track(2, 5);
        let idle = usb_track(2, 6);
        let elsewhere = usb_track(3, 5);
        for r in [playing, idle, elsewhere] {
            f.insert_track_data(r, TrackData::default());
        }
        f.handle_status(&status(1, Some(playing), 0));
        assert!(f.latest_track_data(1).is_some());

        f.handle_status(&status(2, None, 4)); // player 2's stick is pulled
        {
            let cache = f.cache.read();
            assert!(cache.contains_key(&playing), "deck 1 still plays it");
            assert!(!cache.contains_key(&idle));
            assert!(cache.contains_key(&elsewhere), "another player's stick");
        }
        assert!(f.stale.lock().contains(&playing));

        // Deck 1 keeps reporting the track: it is still described.
        f.handle_status(&status(1, Some(playing), 0));
        assert!(f.latest_track_data(1).is_some());

        // Loaded again (perhaps from a new stick reusing the id): asked afresh.
        f.handle_status(&status(1, None, 0));
        f.handle_status(&status(1, Some(playing), 0));
        assert!(f.latest_track_data(1).is_none());
        assert!(!f.cache.read().contains_key(&playing));
        assert!(f.stale.lock().is_empty());
    }

    #[test]
    fn unloading_usb_counts_as_removed() {
        let f = finder();
        let r = usb_track(2, 9);
        f.insert_track_data(r, TrackData::default());
        f.handle_status(&status(2, None, 0));
        assert!(f.cache.read().contains_key(&r), "a mounted stick is kept");
        f.handle_status(&status(2, None, 2));
        assert!(!f.cache.read().contains_key(&r));
    }

    #[test]
    fn retry_delay_doubles_up_to_a_ceiling() {
        let secs = |n| retry_delay(n).as_secs();
        assert_eq!(
            [
                secs(0),
                secs(1),
                secs(2),
                secs(3),
                secs(5),
                secs(6),
                secs(99)
            ],
            [2, 2, 4, 8, 32, 32, 32]
        );
    }

    #[test]
    fn failed_fetches_are_retried_only_when_due_and_once_per_due_time() {
        let f = finder();
        let r = usb_track(2, 5);
        let t0 = Instant::now();
        let at = |s| t0 + Duration::from_secs(s);
        assert!(!f.take_due_retry(r, t0), "nothing has failed yet");

        f.schedule_retry(r, t0);
        assert!(!f.take_due_retry(r, at(1)));
        assert!(f.take_due_retry(r, at(2)));
        assert!(
            !f.take_due_retry(r, at(3)),
            "the attempt is already claimed"
        );

        f.schedule_retry(r, at(3)); // second failure: wait 4s
        assert!(!f.take_due_retry(r, at(6)));
        assert!(f.take_due_retry(r, at(7)));
    }

    #[test]
    fn only_errors_that_could_clear_up_are_retried() {
        let e = |kind| io::Error::new(kind, "x");
        assert!(worth_retrying(&e(io::ErrorKind::TimedOut)));
        assert!(worth_retrying(&e(io::ErrorKind::UnexpectedEof)));
        assert!(worth_retrying(&e(io::ErrorKind::ConnectionRefused)));
        assert!(!worth_retrying(&e(io::ErrorKind::NotFound)));
        assert!(!worth_retrying(&e(io::ErrorKind::Unsupported)));
    }

    #[test]
    fn a_panicking_fetch_does_not_leave_the_track_marked_in_flight() {
        let f = finder();
        let r = usb_track(2, 5);
        assert!(f.in_flight.lock().insert(r));
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            let _in_flight = InFlight {
                finder: &f,
                reference: r,
            };
            panic!("fetch blew up");
        }));
        assert!(outcome.is_err());
        assert!(!f.in_flight.lock().contains(&r));
    }
}
