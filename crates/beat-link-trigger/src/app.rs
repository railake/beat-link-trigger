//! The running application: owns the protocol stack, simulator, trigger engine,
//! shows, Carabiner connection, overlay server and playlist writer, and routes
//! events between them. Replaces the global state spread across `core.clj`,
//! `triggers.clj` and friends.

use crate::carabiner::Carabiner;
use crate::config::{Settings, SyncMode};
use crate::expressions::ExpressionEngine;
use crate::outputs::{Outputs, PlayerCommand};
use crate::overlay::{DeviceInfo, OverlayServer, OverlaySource};
use crate::playlist::{PlaylistOptions, PlaylistWriter};
use crate::recorder::tracklist::{DeckObservation, TrackInfo, TrackKey};
use crate::recorder::{Recorder, RecordingResult};
use crate::shows::{Show, ShowRunner};
use crate::simulator::{SimEvent, Simulator};
use crate::triggers::{Environment, TriggerEngine};
use beat_link::packets::{Beat, CdjStatus, DeviceUpdate, TrackSourceSlot, TrackType};
use beat_link::{
    ArchiveInfo, CompatibilityMode, MetadataArchives, NetworkConfig, ProDjLink, TrackData,
    VirtualCdjSettings,
};
use parking_lot::{Mutex, RwLock};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::thread;
use std::time::{Duration, Instant};

/// Whether we are connected to a DJ Link network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnlineState {
    Offline,
    /// Looking for devices / claiming a device number.
    Connecting,
    Online,
    /// The last attempt to go online gave up; [`App::connection_problem`] says why.
    Failed,
}

/// How long a connection attempt keeps looking for the network before giving up
/// (unless it was started with [`App::stay_online`]).
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Options for constructing the application.
#[derive(Debug, Clone, Default)]
pub struct AppOptions {
    /// Network configuration (ports, forced interface) for the protocol stack.
    pub network: NetworkConfig,
    /// Device number to claim (0 for automatic).
    pub device_number: u8,
    /// Key for Device Library Plus databases (see [`crate::config::load_database_key`]).
    pub database_key: Option<String>,
}

/// The application.
pub struct App {
    me: Weak<App>,
    pub settings: RwLock<Settings>,
    pub settings_path: RwLock<Option<PathBuf>>,
    pub link: Arc<ProDjLink>,
    pub outputs: Arc<Outputs>,
    pub expressions: Arc<ExpressionEngine>,
    pub triggers: Arc<TriggerEngine>,
    pub carabiner: Arc<Carabiner>,
    pub simulator: Arc<Simulator>,
    /// DVS / Performance mode (computer plays audio; optional USB HID CDJ control).
    #[cfg(feature = "dvs")]
    pub dvs: Arc<crate::dvs::Dvs>,
    pub shows: RwLock<Vec<Arc<ShowRunner>>>,
    overlay: Mutex<Option<OverlayServer>>,
    playlist: Mutex<Option<PlaylistWriter>>,
    /// Records sets (audio plus a tracklist); see [`App::start_recording`].
    pub recorder: Recorder,
    /// The DJM mixer's faders, knobs and effects (from its USB MIDI) and on-air
    /// report (from DJ Link); see [`crate::mixer`].
    pub mixer: crate::mixer::MixerMonitor,
    /// The rekordbox collection, shared with the players over the network while
    /// online; see [`crate::rekordbox::share`].
    pub share: Arc<crate::rekordbox::share::CollectionShare>,
    state: Mutex<OnlineState>,
    want_online: AtomicBool,
    /// Retry forever instead of giving up after [`CONNECT_TIMEOUT`] (headless mode).
    retry_forever: AtomicBool,
    /// Bumped by every connect and disconnect, so a stale retry thread stops.
    connect_generation: AtomicU64,
    connection_problem: Mutex<Option<String>>,
    options: AppOptions,
}

/// How to label a media slot of a player, given the player's device name. The XDJ-XZ
/// and XDJ-AZ have two USB slots, which they report using other slot numbers.
pub fn slot_label(device_name: &str, slot: TrackSourceSlot) -> &'static str {
    let xz = device_name == "XDJ-XZ";
    let az = device_name == beat_link::packets::XDJ_AZ_NAME;
    match slot {
        TrackSourceSlot::SdSlot if xz => "USB 1",
        TrackSourceSlot::UsbSlot if xz => "USB 2",
        TrackSourceSlot::UsbSlot if az => "USB 1",
        TrackSourceSlot::SdSlot if az => "USB 2",
        TrackSourceSlot::NoTrack => "no track",
        TrackSourceSlot::CdSlot => "CD",
        TrackSourceSlot::SdSlot => "SD",
        TrackSourceSlot::UsbSlot => "USB",
        TrackSourceSlot::Usb2Slot => "USB 2",
        TrackSourceSlot::Collection => "rekordbox collection",
        TrackSourceSlot::BeatportLinkStreaming | TrackSourceSlot::BeatportLinkStreamingAz => {
            "Beatport LINK"
        }
        TrackSourceSlot::Unknown => "unknown slot",
    }
}

struct AppEnvironment(Weak<App>);

impl Environment for AppEnvironment {
    fn device_present(&self, n: u8) -> bool {
        self.0
            .upgrade()
            .map(|a| a.device_present(n))
            .unwrap_or(false)
    }
    fn track_data(&self, p: u8) -> Option<Arc<TrackData>> {
        self.0.upgrade().and_then(|a| a.track_data(p))
    }
    fn position_ms(&self, p: u8) -> Option<i64> {
        self.0.upgrade().and_then(|a| a.position_ms(p))
    }
    fn is_master(&self, p: u8) -> bool {
        self.0
            .upgrade()
            .and_then(|a| a.simulator.player(p))
            .map(|s| s.master)
            .unwrap_or(false)
    }
}

impl App {
    /// Build the application with settings (does not go online).
    pub fn new(settings: Settings, options: AppOptions) -> Arc<App> {
        let outputs = Arc::new(Outputs::new());
        let expressions = Arc::new(ExpressionEngine::new(outputs.clone()));
        let triggers = TriggerEngine::new(expressions.clone(), outputs.clone());
        let link = ProDjLink::new(options.network.clone());
        let carabiner = Carabiner::new(link.virtual_cdj.clone(), &link.beat_finder);
        let share = crate::rekordbox::share::CollectionShare::new(link.clone());
        let app = Arc::new_cyclic(|me: &Weak<App>| {
            let sink_app = me.clone();
            let simulator = Simulator::start(Arc::new(move |e: SimEvent| {
                if let Some(app) = sink_app.upgrade() {
                    app.handle_sim_event(e);
                }
            }));
            #[cfg(feature = "dvs")]
            let dvs = crate::dvs::Dvs::new(simulator.clone());
            App {
                me: me.clone(),
                settings: RwLock::new(settings.clone()),
                settings_path: RwLock::new(None),
                link,
                outputs,
                expressions,
                triggers,
                carabiner,
                simulator,
                #[cfg(feature = "dvs")]
                dvs,
                shows: RwLock::new(Vec::new()),
                overlay: Mutex::new(None),
                playlist: Mutex::new(None),
                recorder: Recorder::new(),
                mixer: crate::mixer::MixerMonitor::new(),
                share,
                state: Mutex::new(OnlineState::Offline),
                want_online: AtomicBool::new(false),
                retry_forever: AtomicBool::new(false),
                connect_generation: AtomicU64::new(0),
                connection_problem: Mutex::new(None),
                options,
            }
        });
        app.wire();
        app.triggers
            .set_environment(Arc::new(AppEnvironment(app.me.clone())));
        app.triggers.set_carabiner(Some(app.carabiner.clone()));
        app.carabiner.configure(&settings.carabiner);
        app.link
            .archives
            .set_database_key(app.options.database_key.clone());
        app.sync_archives();
        app.triggers.load(&settings);
        for path in settings.shows.clone() {
            if let Err(e) = app.open_show(&path) {
                log::error!("Unable to open show {path:?}: {e}");
            }
        }
        app.apply_services();
        #[cfg(feature = "dvs")]
        {
            app.dvs.apply_config(settings.dvs.clone());
            if settings.dvs.enabled {
                if let Err(e) = app.dvs.set_enabled(true) {
                    log::error!("Unable to start DVS / Performance mode: {e}");
                }
            }
        }
        app
    }

    fn wire(&self) {
        let w = self.me.clone();
        self.link
            .beat_finder
            .raw_packet
            .add(move |p: &beat_link::network::RawPacket| {
                // Our own broadcasts (such as the on-air commands we send) come back
                // to us; only the mixer's packets describe the mixer.
                if let Some(app) = w.upgrade() {
                    if !app.link.device_finder.is_address_ignored(p.address) {
                        app.mixer.observe_link_packet(p);
                    }
                }
            });
        let w = self.me.clone();
        self.link.virtual_cdj.update.add(move |u: &DeviceUpdate| {
            if let (Some(app), DeviceUpdate::Cdj(s)) = (w.upgrade(), u) {
                app.handle_status(s);
            }
        });
        let w = self.me.clone();
        self.link.beat_finder.beat.add(move |b: &Arc<Beat>| {
            if let Some(app) = w.upgrade() {
                app.handle_beat(b);
            }
        });
        let w = self.me.clone();
        self.link.device_finder.device_lost.add(move |a| {
            if let Some(app) = w.upgrade() {
                app.device_lost(a.number);
            }
        });
        let w = self.me.clone();
        self.link.metadata_finder.track_update.add(move |u| {
            if let Some(app) = w.upgrade() {
                let status = app.link.virtual_cdj.latest_cdj_status(u.player);
                for show in app.shows.read().iter() {
                    show.update_player(u.player, u.data.as_ref(), status.as_ref(), None);
                }
            }
        });
        let w = self.me.clone();
        self.outputs.set_command_handler(move |cmd| {
            let app = w.upgrade().ok_or("Application shutting down")?;
            app.player_command(cmd)
        });
        let w = self.me.clone();
        self.outputs
            .set_time_query(move |p| w.upgrade().and_then(|a| a.position_ms(p)));
        let w = self.me.clone();
        self.link.virtual_cdj.lifecycle.add(move |running| {
            if !*running {
                if let Some(app) = w.upgrade() {
                    app.virtual_cdj_stopped();
                }
            }
        });
        let w = self.me.clone();
        self.carabiner.disconnected.add(move |unexpected| {
            if *unexpected {
                log::warn!("Carabiner connection closed unexpectedly.");
            }
            if let Some(app) = w.upgrade() {
                app.settings.write().carabiner.sync_mode = SyncMode::Off;
            }
        });
    }

    // ------------------------------------------------------------------ event routing

    fn handle_status(&self, status: &Arc<CdjStatus>) {
        self.triggers.handle_status(status);
        let player = status.device_number();
        let data = self.track_data(player);
        if self.recorder.is_recording() {
            self.recorder
                .observe(&self.deck_observation(status, data.as_deref()));
        }
        for show in self.shows.read().iter() {
            show.update_player(player, data.as_ref(), Some(status), None);
        }
        if let Some(p) = self.playlist.lock().as_ref() {
            p.handle_status(status, data);
        }
    }

    fn handle_beat(&self, beat: &Arc<Beat>) {
        self.triggers.handle_beat(beat);
        for show in self.shows.read().iter() {
            show.handle_beat(beat);
        }
    }

    fn device_lost(&self, number: u8) {
        self.triggers.device_lost(number);
        self.recorder.deck_lost(number);
        for show in self.shows.read().iter() {
            show.update_player(number, None, None, None);
        }
        // Going offline stops the virtual CDJ before the device finder reports every
        // device lost; that is not the network going away.
        let lost_last = self.is_online()
            && self.link.virtual_cdj.is_running()
            && self.link.device_finder.current_devices().is_empty();
        if lost_last {
            log::warn!(
                "Lost the last DJ Link device; going offline and looking for the network again."
            );
            let w = self.me.clone();
            thread::spawn(move || {
                if let Some(app) = w.upgrade() {
                    app.go_offline_internal();
                    thread::sleep(Duration::from_millis(500));
                    if app.want_online.load(Ordering::SeqCst) {
                        app.start_connecting();
                    }
                }
            });
        }
    }

    fn handle_sim_event(&self, e: SimEvent) {
        match e {
            SimEvent::Status(s) => {
                #[cfg(feature = "dvs")]
                if self.dvs.is_enabled() {
                    if let Some(p) = self.simulator.player(s.device_number()) {
                        // Keep audio loaded when a track appears; playhead sync thread
                        // owns continuous position while playing.
                        let _ = self.dvs.ensure_audio_for_sim(&p);
                        if !p.playing {
                            self.dvs.apply_sim_state(&p);
                        } else {
                            self.dvs.engine().set_playing(p.number, true);
                            self.dvs.engine().set_speed(
                                p.number,
                                beat_link::util::pitch_to_multiplier(
                                    beat_link::util::percentage_to_pitch(p.pitch_percent),
                                ),
                            );
                        }
                    }
                }
                self.handle_status(&s);
            }
            SimEvent::Beat(b) => self.handle_beat(&b),
            SimEvent::Removed(n) => {
                #[cfg(feature = "dvs")]
                self.dvs.engine().unload(n);
                self.device_lost(n);
            }
        }
    }

    /// Turn DVS / Performance mode on or off and remember the choice.
    #[cfg(feature = "dvs")]
    pub fn set_dvs_enabled(&self, enabled: bool) -> Result<(), String> {
        self.dvs.set_enabled(enabled)?;
        self.settings.write().dvs = self.dvs.config();
        Ok(())
    }

    fn player_command(&self, cmd: PlayerCommand) -> Result<(), String> {
        let vcdj = &self.link.virtual_cdj;
        match cmd {
            PlayerCommand::SyncMode(p, s) => {
                vcdj.send_sync_mode_command(p, s).map_err(|e| e.to_string())
            }
            PlayerCommand::AppointMaster(p) => {
                vcdj.appoint_tempo_master(p).map_err(|e| e.to_string())
            }
            PlayerCommand::FaderStart(start, stop) => {
                // Simulated players respond to fader start too.
                for n in &start {
                    self.simulator.update(*n, |p| p.playing = true);
                }
                for n in &stop {
                    self.simulator.update(*n, |p| p.playing = false);
                }
                if vcdj.is_running() {
                    vcdj.send_fader_start_command(&start, &stop)
                        .map_err(|e| e.to_string())
                } else {
                    Ok(())
                }
            }
            PlayerCommand::OnAir(set) => vcdj.send_on_air_command(&set).map_err(|e| e.to_string()),
            PlayerCommand::LinkTempo(bpm) => self.carabiner.set_link_tempo(bpm),
            PlayerCommand::MetadataArchive(slot, Some(path)) => {
                self.attach_archive(slot, &path).map(|_| ())
            }
            PlayerCommand::MetadataArchive(slot, None) => {
                self.detach_archive(slot);
                Ok(())
            }
            PlayerCommand::Recording(true) => self.start_recording().map(|_| ()),
            PlayerCommand::Recording(false) => {
                self.stop_recording();
                Ok(())
            }
            PlayerCommand::Deck(deck, command) => self.deck_command(deck, &command),
        }
    }

    // ------------------------------------------------------------------ set recording

    /// Start recording the set with the recorder settings, returning the audio file's
    /// path. The tracklist is written next to it. Does nothing when already recording.
    pub fn start_recording(&self) -> Result<PathBuf, String> {
        let config = self.settings.read().recorder.clone();
        self.recorder.start(&config)
    }

    /// Stop recording, finishing the audio file and tracklist.
    pub fn stop_recording(&self) -> Option<RecordingResult> {
        self.recorder.stop()
    }

    /// The model of a device on the network (or a simulated player).
    fn device_model(&self, number: u8) -> Option<String> {
        if self.simulator.player(number).is_some() {
            return Some("Simulated CDJ".into());
        }
        self.link
            .device_finder
            .latest_announcement_from(number)
            .map(|a| a.name)
    }

    /// What the recorder's tracklist needs to know about a deck.
    fn deck_observation(&self, status: &CdjStatus, data: Option<&TrackData>) -> DeckObservation {
        let player = status.device_number();
        let loaded = status.is_track_loaded() && status.track_type != TrackType::NoTrack;
        let track = loaded.then_some(TrackKey {
            source_player: status.track_source_player,
            source_slot: status.track_source_slot,
            track_type: status.track_type,
            rekordbox_id: status.rekordbox_id,
        });
        // Right after a load the metadata finder may still hold the previous track. The
        // Opus Quad's ids are matched through its archives, so they cannot be compared.
        let current = |d: &&TrackData| {
            status.header.is_from_opus_quad()
                || d.reference
                    .as_ref()
                    .map_or(true, |r| r.rekordbox_id == status.rekordbox_id)
        };
        let label = |item: &Option<beat_link::data::SearchableItem>| {
            item.as_ref().map(|i| i.label.clone()).unwrap_or_default()
        };
        let info = data
            .filter(current)
            .and_then(|d| d.metadata.as_ref())
            .map(|md| TrackInfo {
                title: md.title.clone(),
                artist: label(&md.artist),
                album: label(&md.album),
                label: label(&md.label),
                genre: label(&md.genre),
                key: label(&md.key),
                bpm: (md.tempo > 0).then_some(f64::from(md.tempo) / 100.0),
            });
        let source = if loaded {
            self.track_source_description(status)
        } else {
            None
        }
        .map(|description| {
            // Name the model holding the media, which tells two USBs apart at a glance.
            match self.device_model(status.track_source_player) {
                Some(model)
                    if description.starts_with("Player ") && !description.contains(&model) =>
                {
                    format!("{description} ({model})")
                }
                _ => description,
            }
        });
        DeckObservation {
            player,
            deck_name: self
                .device_model(player)
                .unwrap_or_else(|| status.device_name().to_string()),
            track,
            playing: loaded && status.is_playing(),
            on_air: status.is_on_air(),
            info,
            source,
        }
    }

    // ------------------------------------------------------------------ Opus Quad metadata archives

    /// The metadata archives standing in for the media in an Opus Quad's USB slots.
    pub fn archives(&self) -> Arc<MetadataArchives> {
        self.link.archives.clone()
    }

    /// How we joined the network, when online.
    pub fn compatibility_mode(&self) -> Option<CompatibilityMode> {
        self.is_online().then(|| self.link.virtual_cdj.mode())
    }

    /// Attach a metadata archive to an Opus Quad USB slot (1-3), remembering it in the settings.
    pub fn attach_archive(&self, slot: u8, path: &Path) -> Result<ArchiveInfo, String> {
        let info = self
            .link
            .archives
            .attach(slot, path)
            .map_err(|e| e.to_string())?;
        self.settings
            .write()
            .metadata_archives
            .insert(slot, path.to_path_buf());
        Ok(info)
    }

    /// Remove the metadata archive from an Opus Quad USB slot.
    pub fn detach_archive(&self, slot: u8) {
        self.link.archives.detach(slot);
        self.settings.write().metadata_archives.remove(&slot);
    }

    /// Make the attached archives match the settings.
    fn sync_archives(&self) {
        let wanted = self.settings.read().metadata_archives.clone();
        for info in self.link.archives.attached() {
            if wanted.get(&info.slot) != Some(&info.path) {
                self.link.archives.detach(info.slot);
            }
        }
        for (slot, path) in wanted {
            if self.link.archives.info(slot).is_none() {
                if let Err(e) = self.link.archives.attach(slot, &path) {
                    log::error!("Unable to attach metadata archive {path:?} to USB {slot}: {e}");
                }
            }
        }
    }

    /// Describe where the track loaded on a player came from, if it has one.
    pub fn track_source_description(&self, status: &CdjStatus) -> Option<String> {
        if status.track_type == TrackType::NoTrack || status.track_source_player == 0 {
            return None;
        }
        let source = status.track_source_player;
        if status.header.is_from_opus_quad()
            && self
                .compatibility_mode()
                .is_some_and(CompatibilityMode::is_opus)
        {
            let archive = self
                .link
                .archives
                .info(source)
                .and_then(|i| i.path.file_name().map(|n| n.to_string_lossy().into_owned()))
                .unwrap_or_else(|| "no metadata archive".into());
            return Some(format!("Opus Quad USB {source} ({archive})"));
        }
        let name = self
            .link
            .device_finder
            .latest_announcement_from(source)
            .map(|a| a.name)
            .unwrap_or_else(|| status.device_name().to_string());
        Some(format!(
            "Player {source} {}",
            slot_label(&name, status.track_source_slot)
        ))
    }

    /// Whether a Device Library Plus database key is configured.
    pub fn has_database_key(&self) -> bool {
        self.link.archives.using_device_library_plus()
    }

    /// Set (or clear) the Device Library Plus database key, optionally storing it for
    /// future runs, and reattach archives so they use (or stop using) their
    /// `exportLibrary.db`. The Opus Quad mode changes the next time we go online.
    pub fn set_database_key(&self, key: Option<String>, persist: bool) -> std::io::Result<()> {
        let key = key.map(|k| k.trim().to_string()).filter(|k| !k.is_empty());
        if persist {
            crate::config::store_database_key(key.as_deref())?;
        }
        self.link.archives.set_database_key(key);
        for info in self.link.archives.attached() {
            if let Err(e) = self.link.archives.attach(info.slot, &info.path) {
                log::error!(
                    "Unable to reattach metadata archive {:?} to USB {}: {e}",
                    info.path,
                    info.slot
                );
            }
        }
        Ok(())
    }

    // ------------------------------------------------------------------ queries

    pub fn device_present(&self, n: u8) -> bool {
        self.simulator.player(n).is_some()
            || (self.is_online()
                && self
                    .link
                    .device_finder
                    .latest_announcement_from(n)
                    .is_some())
    }

    pub fn track_data(&self, player: u8) -> Option<Arc<TrackData>> {
        match self.simulator.player(player) {
            Some(p) => p.track_data(),
            None => self.link.metadata_finder.latest_track_data(player),
        }
    }

    pub fn position_ms(&self, player: u8) -> Option<i64> {
        match self.simulator.player(player) {
            Some(p) if p.track.is_some() => Some(p.position_ms as i64),
            Some(_) => None,
            None => self.link.time_finder.time_for(player),
        }
    }

    /// The latest status of a player (real or simulated).
    pub fn latest_status(&self, player: u8) -> Option<Arc<CdjStatus>> {
        match self.simulator.player(player) {
            Some(mut p) => Some(p.status()),
            None => self.link.virtual_cdj.latest_cdj_status(player),
        }
    }

    // ------------------------------------------------------------------ online / offline

    pub fn online_state(&self) -> OnlineState {
        *self.state.lock()
    }

    pub fn is_online(&self) -> bool {
        self.online_state() == OnlineState::Online
    }

    /// Why the last connection attempt failed, when [`OnlineState::Failed`].
    pub fn connection_problem(&self) -> Option<String> {
        self.connection_problem.lock().clone()
    }

    /// While online, one line saying whether BLT is acting as a player (which it
    /// does whenever a player number, 1–4, is free) and why not when it isn't.
    pub fn player_number_note(&self) -> Option<String> {
        if !self.is_online() {
            return None;
        }
        let vcdj = &self.link.virtual_cdj;
        if vcdj.is_changing_number() {
            return Some("Choosing a new player number…".into());
        }
        let number = vcdj.device_number();
        let mode = vcdj.mode();
        Some(if vcdj.is_sending_status() {
            format!("Acting as player {number}, so BLT can be tempo master and use Full Link sync.")
        } else if mode.is_opus() {
            format!(
                "Device {number}: BLT can't act as a player in {} mode.",
                mode.description()
            )
        } else if self.options.device_number != 0 {
            format!("Device {number}, as set on the command line. Only players 1–4 can be tempo master.")
        } else {
            format!(
                "Device {number}: players 1–4 are all in use. BLT becomes a player once one of those numbers has been free for a minute."
            )
        })
    }

    /// The virtual CDJ left the network. Unless that was our doing (going offline, or
    /// losing the last device), go back online: this happens when it can't claim a new
    /// device number after giving its own up to a player.
    fn virtual_cdj_stopped(&self) {
        let generation = self.connect_generation.load(Ordering::SeqCst);
        let w = self.me.clone();
        thread::spawn(move || {
            // Going offline on purpose stops the virtual CDJ before updating our state,
            // so give that a moment to finish before deciding this was unexpected.
            thread::sleep(Duration::from_millis(250));
            let Some(app) = w.upgrade() else { return };
            let unexpected = app.connect_generation.load(Ordering::SeqCst) == generation
                && app.want_online.load(Ordering::SeqCst)
                && app.is_online()
                && !app.link.virtual_cdj.is_running();
            if unexpected {
                log::warn!("The virtual CDJ left the network unexpectedly; reconnecting.");
                app.go_offline_internal();
                thread::sleep(Duration::from_millis(500));
                if app.want_online.load(Ordering::SeqCst) {
                    app.start_connecting();
                }
            }
        });
    }

    /// Start trying to go online in the background. Gives up (moving to
    /// [`OnlineState::Failed`]) if no network is found within [`CONNECT_TIMEOUT`];
    /// call again to retry.
    pub fn go_online(&self) {
        self.retry_forever.store(false, Ordering::SeqCst);
        self.start_connecting();
    }

    /// Like [`App::go_online`], but keep retrying until it works or
    /// [`App::go_offline`] is called (for headless operation, where nobody is
    /// around to press Reconnect).
    pub fn stay_online(&self) {
        self.retry_forever.store(true, Ordering::SeqCst);
        self.start_connecting();
    }

    fn start_connecting(&self) {
        self.want_online.store(true, Ordering::SeqCst);
        let generation = {
            let mut s = self.state.lock();
            if matches!(*s, OnlineState::Connecting | OnlineState::Online) {
                return;
            }
            *s = OnlineState::Connecting;
            *self.connection_problem.lock() = None;
            self.connect_generation.fetch_add(1, Ordering::SeqCst) + 1
        };
        let w = self.me.clone();
        let started = Instant::now();
        // While retrying, report each distinct problem once rather than every attempt.
        let mut last_problem: Option<String> = None;
        thread::Builder::new()
            .name("Going online".into())
            .spawn(move || loop {
                let Some(app) = w.upgrade() else { break };
                if app.connect_generation.load(Ordering::SeqCst) != generation || !app.want_online.load(Ordering::SeqCst) {
                    break;
                }
                if !app.retry_forever.load(Ordering::SeqCst) && started.elapsed() >= CONNECT_TIMEOUT {
                    let problem = last_problem.take().unwrap_or_else(|| "No DJ Link devices found.".to_string());
                    log::warn!("Giving up on going online: {problem}");
                    app.link.go_offline();
                    let mut s = app.state.lock();
                    if app.connect_generation.load(Ordering::SeqCst) == generation {
                        *app.connection_problem.lock() = Some(problem);
                        *s = OnlineState::Failed;
                    }
                    break;
                }
                let settings = app.settings.read().clone();
                let vsettings = VirtualCdjSettings {
                    device_name: settings.device_name.clone(),
                    device_number: app.options.device_number,
                    // Always act as a real player when a player number is free.
                    use_standard_player_number: true,
                    send_status: true,
                    device_wait: Duration::from_secs(2),
                    ..Default::default()
                };
                match app.link.go_online(vsettings) {
                    Ok(()) => {
                        if app.connect_generation.load(Ordering::SeqCst) != generation {
                            // Disconnected (or restarted) while this attempt was in flight.
                            if !app.want_online.load(Ordering::SeqCst) {
                                app.link.go_offline();
                            }
                            break;
                        }
                        let mode = app.link.virtual_cdj.mode();
                        if mode.is_opus() {
                            log::info!("Working with an Opus Quad in {} mode.", mode.description());
                            if app.link.archives.attached().is_empty() {
                                log::warn!("No metadata archives are attached, so track metadata will not be available for the Opus Quad.");
                            }
                        }
                        {
                            // Check again under the lock, so a Disconnect that came in
                            // meanwhile isn't overwritten with Online.
                            let mut s = app.state.lock();
                            if app.connect_generation.load(Ordering::SeqCst) != generation {
                                break;
                            }
                            *s = OnlineState::Online;
                        }
                        log::info!(
                            "Online as device {} ({}) at {:?}",
                            app.link.virtual_cdj.device_number(),
                            app.link.virtual_cdj.device_name(),
                            app.link.virtual_cdj.local_address()
                        );
                        app.triggers.run_global("online");
                        break;
                    }
                    Err(beat_link::VirtualCdjError::NoDevices) => {
                        drop(app);
                        thread::sleep(Duration::from_millis(500));
                    }
                    Err(e) => {
                        let problem = e.to_string();
                        if last_problem.as_deref() == Some(problem.as_str()) {
                            log::debug!("Still unable to go online: {problem}; will retry.");
                        } else {
                            log::warn!("Unable to go online: {problem}; will retry.");
                            last_problem = Some(problem);
                        }
                        // After Disconnect and Connect, a newer attempt owns the link.
                        if app.connect_generation.load(Ordering::SeqCst) == generation {
                            app.link.go_offline();
                        }
                        drop(app);
                        thread::sleep(Duration::from_secs(2));
                    }
                }
            })
            .ok();
    }

    /// Go offline and stop trying to reconnect.
    pub fn go_offline(&self) {
        self.want_online.store(false, Ordering::SeqCst);
        self.connect_generation.fetch_add(1, Ordering::SeqCst);
        *self.connection_problem.lock() = None;
        self.go_offline_internal();
    }

    fn go_offline_internal(&self) {
        let was_online = self.is_online();
        if was_online {
            self.triggers.run_global("offline");
        }
        if self.carabiner.state().sync_mode != SyncMode::Off {
            let _ = self.carabiner.set_sync_mode(SyncMode::Off);
        }
        self.link.go_offline();
        *self.state.lock() = OnlineState::Offline;
    }

    // ------------------------------------------------------------------ settings and files

    /// Snapshot the current configuration (with the live trigger list).
    pub fn current_settings(&self) -> Settings {
        let mut s = self.settings.read().clone();
        s.triggers = self.triggers.configs();
        s.shows = self.shows.read().iter().filter_map(|r| r.path()).collect();
        s
    }

    /// Replace the configuration: reloads triggers and restarts services.
    pub fn apply_settings(&self, settings: Settings) {
        let playlist_changed = self.settings.read().playlist != settings.playlist;
        *self.settings.write() = settings.clone();
        self.carabiner.configure(&settings.carabiner);
        self.sync_archives();
        // As the original does when loading triggers while online: the old offline
        // expression runs before they unload, the new online one once they load.
        let online = self.is_online();
        if online {
            self.triggers.run_global("offline");
        }
        self.triggers.load(&settings);
        if online {
            self.triggers.run_global("online");
        }
        if playlist_changed {
            // A different file or options: close the writer so it is reopened below.
            let old = self.playlist.lock().take();
            if let Some(w) = old {
                w.close();
            }
        }
        self.apply_services();
    }

    /// Save to the current settings file (or the given one).
    pub fn save(&self, path: Option<&Path>) -> std::io::Result<PathBuf> {
        let path = path
            .map(Path::to_path_buf)
            .or_else(|| self.settings_path.read().clone())
            .unwrap_or_else(crate::config::default_preferences_path);
        self.current_settings().save(&path)?;
        *self.settings_path.write() = Some(path.clone());
        Ok(path)
    }

    /// Load a trigger file (`.bltj`, or a `.blt` from the Java version).
    pub fn load_file(&self, path: &Path) -> std::io::Result<()> {
        let ext = path.extension().and_then(|e| e.to_str());
        let settings = if ext == Some("blt") {
            // A Java trigger file only holds triggers and a few settings: keep the
            // rest of the current configuration rather than resetting it.
            crate::legacy::import_blt_onto(path, self.current_settings())?
        } else {
            Settings::load(path)?
        };
        self.apply_settings(settings);
        // Only a `.bltj` can be saved back to; after an import, Save writes the
        // preferences until Save As picks a file.
        *self.settings_path.write() = (ext == Some("bltj")).then(|| path.to_path_buf());
        Ok(())
    }

    /// Open a show file (`.blsj`, or a `.bls` from the Java version).
    pub fn open_show(&self, path: &Path) -> std::io::Result<Arc<ShowRunner>> {
        if let Some(existing) = self
            .shows
            .read()
            .iter()
            .find(|s| s.path().as_deref() == Some(path))
        {
            return Ok(existing.clone());
        }
        let show = Show::load(path)?;
        let runner = ShowRunner::new(
            show,
            Some(path.to_path_buf()),
            self.expressions.clone(),
            self.outputs.clone(),
        );
        self.shows.write().push(runner.clone());
        Ok(runner)
    }

    /// Create a new, empty show to be saved at `path`.
    pub fn new_show(&self, path: &Path) -> std::io::Result<Arc<ShowRunner>> {
        let show = Show::default();
        let path = path.with_extension(crate::shows::SHOW_FILE_EXTENSION);
        show.save(&path)?;
        self.open_show(&path)
    }

    pub fn close_show(&self, index: usize) {
        let removed = {
            let mut shows = self.shows.write();
            if index < shows.len() {
                Some(shows.remove(index))
            } else {
                None
            }
        };
        if let Some(r) = removed {
            r.shutdown();
        }
    }

    /// Start or stop the overlay server and playlist writer to match settings.
    pub fn apply_services(&self) {
        let settings = self.settings.read().clone();
        {
            let mut overlay = self.overlay.lock();
            let restart = match overlay.as_ref() {
                Some(o) => !settings.overlay.enabled || o.port != settings.overlay.port,
                None => settings.overlay.enabled,
            };
            if restart {
                if let Some(o) = overlay.take() {
                    o.stop();
                }
                if settings.overlay.enabled {
                    let source: Arc<dyn OverlaySource> = Arc::new(AppOverlay(self.me.clone()));
                    match OverlayServer::start(
                        settings.overlay.port,
                        settings.overlay.template.clone(),
                        settings.overlay.public_folder.clone(),
                        source,
                    ) {
                        Ok(s) => *overlay = Some(s),
                        Err(e) => log::error!(
                            "Unable to start OBS overlay server on port {}: {e}",
                            settings.overlay.port
                        ),
                    }
                }
            } else if let Some(o) = overlay.as_ref() {
                // Same port: pick up a new template or public folder in place.
                o.set_files(
                    settings.overlay.template.clone(),
                    settings.overlay.public_folder.clone(),
                );
            }
        }
        {
            let mut playlist = self.playlist.lock();
            let wanted = settings.playlist.enabled && settings.playlist.file.is_some();
            match (wanted, playlist.is_some()) {
                (true, false) => {
                    let opts = PlaylistOptions {
                        min_play_seconds: settings.playlist.min_play_seconds,
                        on_air_only: false,
                        master_only: settings.playlist.master_only,
                    };
                    match PlaylistWriter::open(
                        settings.playlist.file.as_ref().unwrap(),
                        settings.playlist.append,
                        opts,
                    ) {
                        Ok(w) => *playlist = Some(w),
                        Err(e) => log::error!("Unable to open playlist file: {e}"),
                    }
                }
                (false, true) => {
                    if let Some(w) = playlist.take() {
                        w.close();
                    }
                }
                _ => {}
            }
        }
    }

    pub fn overlay_port(&self) -> Option<u16> {
        self.overlay.lock().as_ref().map(|o| o.port)
    }

    pub fn playlist_file(&self) -> Option<PathBuf> {
        self.playlist
            .lock()
            .as_ref()
            .map(|p| p.file().to_path_buf())
    }

    /// Generate the expression report HTML.
    pub fn expression_report(&self) -> String {
        let shows: Vec<(String, Show)> = self
            .shows
            .read()
            .iter()
            .map(|r| (r.title(), r.show.read().clone()))
            .collect();
        crate::report::build(&self.current_settings(), &shows)
    }

    /// Shut everything down (running shutdown expressions).
    pub fn shutdown(&self) {
        self.go_offline();
        #[cfg(feature = "dvs")]
        let _ = self.dvs.set_enabled(false);
        self.simulator.stop();
        let shows: Vec<Arc<ShowRunner>> = std::mem::take(&mut *self.shows.write());
        for s in shows {
            s.shutdown();
        }
        self.triggers.shutdown_all();
        if let Some(o) = self.overlay.lock().take() {
            o.stop();
        }
        if let Some(p) = self.playlist.lock().take() {
            p.close();
        }
        self.stop_recording();
        self.recorder.stop_monitor();
        self.carabiner.disconnect();
    }

    /// Information about every device (real or simulated) for status displays.
    pub fn devices(&self) -> Vec<DeviceInfo> {
        let mut result = Vec::new();
        for p in self.simulator.players() {
            let mut sp = p.clone();
            result.push(DeviceInfo {
                number: p.number,
                name: "Simulated CDJ".into(),
                address: "127.0.0.1".into(),
                status: Some(sp.status()),
                track: p.track_data(),
                position_ms: if p.track.is_some() {
                    Some(p.position_ms as i64)
                } else {
                    None
                },
            });
        }
        if self.is_online() {
            for a in self.link.device_finder.current_devices() {
                if result.iter().any(|d| d.number == a.number) {
                    continue;
                }
                result.push(DeviceInfo {
                    number: a.number,
                    name: a.name.clone(),
                    address: a.address.to_string(),
                    status: self.link.virtual_cdj.latest_cdj_status(a.number),
                    track: self.link.metadata_finder.latest_track_data(a.number),
                    position_ms: self.link.time_finder.time_for(a.number),
                });
            }
        }
        result.sort_by_key(|d| d.number);
        result
    }

    /// The current tempo master's device number, if any.
    pub fn master(&self) -> Option<u8> {
        self.simulator
            .players()
            .iter()
            .find(|p| p.master)
            .map(|p| p.number)
            .or_else(|| {
                if self.is_online() {
                    self.link
                        .virtual_cdj
                        .tempo_master()
                        .map(|m| m.device_number())
                } else {
                    None
                }
            })
    }
}

struct AppOverlay(Weak<App>);

impl OverlaySource for AppOverlay {
    fn devices(&self) -> Vec<DeviceInfo> {
        self.0.upgrade().map(|a| a.devices()).unwrap_or_default()
    }
    fn master(&self) -> Option<u8> {
        self.0.upgrade().and_then(|a| a.master())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{EnabledMode, PlayerChoice, TriggerConfig};

    #[test]
    fn slot_labels_follow_the_hardware() {
        assert_eq!(slot_label("CDJ-3000", TrackSourceSlot::SdSlot), "SD");
        assert_eq!(slot_label("CDJ-3000", TrackSourceSlot::UsbSlot), "USB");
        assert_eq!(slot_label("XDJ-XZ", TrackSourceSlot::SdSlot), "USB 1");
        assert_eq!(slot_label("XDJ-XZ", TrackSourceSlot::UsbSlot), "USB 2");
        assert_eq!(slot_label("XDJ-AZ", TrackSourceSlot::UsbSlot), "USB 1");
        assert_eq!(slot_label("XDJ-AZ", TrackSourceSlot::Usb2Slot), "USB 2");
        assert_eq!(
            slot_label("XDJ-AZ", TrackSourceSlot::BeatportLinkStreamingAz),
            "Beatport LINK"
        );
    }

    #[test]
    fn metadata_archives_follow_settings() {
        let dir = tempfile::tempdir().unwrap();
        let usb = dir.path().join("usb");
        beat_link::archive::testing::write_usb(&usb, 2);
        let blm = dir.path().join("usb.blm");
        beat_link::archive::create_archive(&usb, &blm, |_, _| true).unwrap();

        let mut settings = Settings::default();
        settings.metadata_archives.insert(3, blm.clone());
        let app = App::new(settings, AppOptions::default());
        assert_eq!(app.archives().info(3).unwrap().track_count, 2);
        assert!(
            app.attach_archive(4, &blm).is_err(),
            "the Opus Quad has three USB slots"
        );
        app.attach_archive(1, &blm).unwrap();
        assert_eq!(app.current_settings().metadata_archives.len(), 2);

        // Expressions can attach and remove archives too.
        let engine = &app.expressions;
        engine
            .engine()
            .eval::<()>("detach_metadata_archive(3)")
            .unwrap();
        assert!(app.archives().info(3).is_none());
        assert_eq!(
            app.current_settings()
                .metadata_archives
                .keys()
                .copied()
                .collect::<Vec<_>>(),
            vec![1]
        );

        // Loading settings without archives detaches them.
        app.apply_settings(Settings::default());
        assert!(app.archives().attached().is_empty());
        app.shutdown();
    }

    #[test]
    fn opening_a_java_trigger_file_keeps_other_settings() {
        let dir = tempfile::tempdir().unwrap();
        let blt = dir.path().join("old.blt");
        std::fs::write(
            &blt,
            r#"{:beat-link-trigger-version "0.5.5", :triggers [{:enabled "Always" :comment "Old"}]}"#,
        )
        .unwrap();
        let settings = Settings {
            device_name: "Booth".into(),
            recorder: crate::recorder::RecorderConfig {
                folder: Some(dir.path().to_path_buf()),
                ..Default::default()
            },
            ..Default::default()
        };
        let app = App::new(settings, AppOptions::default());
        let club = dir.path().join("club.bltj");
        app.save(Some(&club)).unwrap();

        app.load_file(&blt).unwrap();
        let s = app.current_settings();
        assert_eq!(s.triggers.len(), 1);
        assert_eq!(s.triggers[0].comment, "Old");
        assert_eq!(s.device_name, "Booth");
        assert_eq!(s.recorder.folder.as_deref(), Some(dir.path()));
        // Save must not write the imported triggers over club.bltj.
        assert_eq!(*app.settings_path.read(), None);

        app.load_file(&club).unwrap();
        assert_eq!(app.settings_path.read().as_deref(), Some(club.as_path()));
        app.shutdown();
    }

    #[test]
    fn loading_settings_reopens_a_changed_playlist() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first.csv");
        let second = dir.path().join("second.csv");
        let with_playlist = |file: &Path| {
            let mut s = Settings::default();
            s.playlist.enabled = true;
            s.playlist.file = Some(file.to_path_buf());
            s
        };
        let app = App::new(with_playlist(&first), AppOptions::default());
        assert_eq!(app.playlist_file().as_deref(), Some(first.as_path()));
        app.apply_settings(with_playlist(&second));
        assert_eq!(app.playlist_file().as_deref(), Some(second.as_path()));
        app.apply_settings(Settings::default());
        assert_eq!(app.playlist_file(), None);
        app.shutdown();
    }

    #[test]
    fn simulator_drives_triggers_and_overlay_params() {
        let settings = Settings {
            triggers: vec![TriggerConfig {
                players: PlayerChoice::Master,
                enabled: EnabledMode::Always,
                output: Some("Test".into()),
                expressions: [(
                    "beat".to_string(),
                    "globals.increment(\"beats\");".to_string(),
                )]
                .into_iter()
                .collect(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let app = App::new(settings, AppOptions::default());
        app.outputs.midi.set_record_only(true);
        let n = app.simulator.add_player().unwrap();
        app.simulator.update(n, |p| {
            p.track = Some(0);
            p.position_ms = 10_000.0;
            p.playing = true;
        });
        thread::sleep(Duration::from_millis(1500));
        let views = app.triggers.views();
        assert!(
            views[0].tripped,
            "master trigger tripped by simulated player"
        );
        assert!(app.expressions.globals.get("beats").as_int().unwrap_or(0) >= 1);
        let params = crate::overlay::build_params(&AppOverlay(Arc::downgrade(&app)));
        assert_eq!(
            params["players"][n.to_string()]["track"]["title"],
            "Concrete Angel (Original Mix)"
        );
        assert_eq!(params["master"]["number"], n);
        app.simulator.remove_player(n);
        assert!(!app.triggers.views()[0].tripped);
        let midi = app.outputs.midi.history();
        assert_eq!(midi.first().unwrap().1[0], 0x90);
        assert_eq!(midi.last().unwrap().1[0], 0x80);
        app.shutdown();
    }

    #[test]
    fn imported_show_responds_to_simulated_sample_track() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../doc/modules/ROOT/attachments/BreakBuddy.bls");
        if !path.exists() {
            return;
        }
        let app = App::new(Settings::default(), AppOptions::default());
        let runner = app.open_show(&path).unwrap();
        let n = app.simulator.add_player().unwrap();
        // Sample track 1 has the signature of the BreakBuddy show's track.
        app.simulator.update(n, |p| {
            p.track = Some(0);
            p.position_ms = 0.0;
        });
        thread::sleep(Duration::from_millis(500));
        let events = runner.take_events();
        assert!(
            events.contains(&crate::shows::ShowEvent::Loaded(
                "6c8139bd531a417999317a9d024d6d8ea6993507".into()
            )),
            "{events:?}"
        );
        app.shutdown();
    }

    #[test]
    fn reloading_triggers_online_runs_offline_then_online() {
        let mut old = Settings::default();
        old.expressions.insert(
            "offline".into(),
            "globals.increment(\"old_offline\");".into(),
        );
        let mut new = Settings::default();
        new.expressions
            .insert("online".into(), "globals.increment(\"new_online\");".into());
        let app = App::new(old.clone(), AppOptions::default());
        let globals = &app.expressions.globals;
        // Offline, neither runs.
        app.apply_settings(new.clone());
        app.apply_settings(old);
        assert!(globals.get("old_offline").is_unit());
        assert!(globals.get("new_online").is_unit());
        *app.state.lock() = OnlineState::Online;
        app.apply_settings(new);
        assert_eq!(globals.get("old_offline").as_int().unwrap(), 1);
        assert_eq!(globals.get("new_online").as_int().unwrap(), 1);
        *app.state.lock() = OnlineState::Offline;
        app.shutdown();
    }
}
