//! DVS / Performance mode: Beat Link Trigger plays the audio, and a CDJ in HID
//! controller mode (USB) can needle-search that playhead.
//!
//! This is how djay Pro and rekordbox Performance mode do needle search — the
//! player is no longer playing its own USB/SD media. Without a USB HID link the
//! mode still runs: virtual decks play through the computer's speakers and the
//! GUI waveforms seek the software playhead. Plug a CDJ (or a DJM that forwards
//! its HID) in LINK CONTROL / USB MIDI mode to drive that playhead from the
//! player's needle pad and to push elapsed time back onto the CDJ display.

mod decode;
mod engine;
pub mod hid;

pub use decode::{decode_file, Pcm};
pub use engine::{DeckSnapshot, Engine};
pub use hid::control::{needle_to_ms, InputReport, OutputReport};
pub use hid::{list_devices, HidDeviceInfo, HidEvent};

use crate::simulator::{sample_tracks, SimulatedPlayer, Simulator};
use engine::Engine as AudioEngine;
use hid::{HidBridge, HidEvent as BridgeEvent};
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::thread;
use std::time::Duration;

/// Saved DVS / Performance settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case", default)]
pub struct DvsConfig {
    /// When on, virtual decks play audio through this computer and accept needle seek.
    pub enabled: bool,
    /// Optional HID device path per deck number (1–4).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub hid_paths: BTreeMap<u8, String>,
}

impl DvsConfig {
    pub fn is_default(&self) -> bool {
        !self.enabled && self.hid_paths.is_empty()
    }
}

/// Live DVS service owned by [`crate::app::App`].
pub struct Dvs {
    me: Mutex<Weak<Dvs>>,
    config: RwLock<DvsConfig>,
    engine: Arc<AudioEngine>,
    hid: Arc<HidBridge>,
    simulator: Arc<Simulator>,
    /// What audio is loaded on each deck.
    sources: Mutex<BTreeMap<u8, DeckSource>>,
    sync_running: AtomicBool,
}

/// The audio loaded on a deck.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeckSource {
    /// A tone standing in for this sample track.
    Tone(usize),
    /// A decoded audio file (see [`Dvs::load_file`]).
    File,
}

impl Dvs {
    pub fn new(simulator: Arc<Simulator>) -> Arc<Self> {
        let hold: Arc<Mutex<Weak<Dvs>>> = Arc::new(Mutex::new(Weak::new()));
        let hold_for_hid = hold.clone();
        let sim_for_hid = simulator.clone();
        let hid = HidBridge::new(Arc::new(move |event| {
            if let Some(dvs) = hold_for_hid.lock().upgrade() {
                dvs.handle_hid(event, &sim_for_hid);
            }
        }));
        let dvs = Arc::new(Dvs {
            me: Mutex::new(Weak::new()),
            config: RwLock::new(DvsConfig::default()),
            engine: AudioEngine::new(),
            hid,
            simulator: simulator.clone(),
            sources: Mutex::new(BTreeMap::new()),
            sync_running: AtomicBool::new(false),
        });
        *dvs.me.lock() = Arc::downgrade(&dvs);
        *hold.lock() = Arc::downgrade(&dvs);
        dvs
    }

    pub fn config(&self) -> DvsConfig {
        self.config.read().clone()
    }

    pub fn apply_config(&self, config: DvsConfig) {
        *self.config.write() = config;
    }

    pub fn is_enabled(&self) -> bool {
        self.config.read().enabled
    }

    pub fn engine(&self) -> &AudioEngine {
        &self.engine
    }

    /// Turn DVS mode on or off.
    pub fn set_enabled(self: &Arc<Self>, enabled: bool) -> Result<(), String> {
        {
            let mut cfg = self.config.write();
            // `apply_config` may already have set the flag (restoring saved
            // settings), so also compare with what is actually running.
            if cfg.enabled == enabled && self.engine.is_running() == enabled {
                return Ok(());
            }
            cfg.enabled = enabled;
        }
        if enabled {
            self.simulator
                .external_transport
                .store(true, Ordering::SeqCst);
            if let Err(e) = self.engine.start() {
                // Leave DVS off rather than on with nothing driving the decks.
                self.config.write().enabled = false;
                self.simulator
                    .external_transport
                    .store(false, Ordering::SeqCst);
                return Err(e);
            }
            self.hid.start();
            self.start_playhead_sync();
            // If nothing was bound yet, attach the first Pioneer HID interface to
            // the lowest virtual deck so a freshly plugged CDJ starts working.
            if self.config.read().hid_paths.is_empty() {
                if let Ok(devices) = list_devices() {
                    if let (Some(dev), Some(deck)) = (
                        devices.first(),
                        self.simulator.players().iter().map(|p| p.number).min(),
                    ) {
                        self.set_hid_path(deck, Some(dev.path.clone()));
                    }
                }
            }
            for p in self.simulator.players() {
                let _ = self.ensure_audio_for_sim(&p);
                self.apply_sim_state(&p);
                if let Some(path) = self.config.read().hid_paths.get(&p.number).cloned() {
                    let length = self.engine.snapshot(p.number).length_ms;
                    self.hid.bind(p.number, Some(path), "CDJ", length);
                }
            }
            log::info!("DVS / Performance mode on");
            Ok(())
        } else {
            self.sync_running.store(false, Ordering::SeqCst);
            self.simulator
                .external_transport
                .store(false, Ordering::SeqCst);
            self.hid.stop();
            self.engine.stop();
            self.sources.lock().clear();
            log::info!("DVS / Performance mode off");
            Ok(())
        }
    }

    pub fn set_hid_path(&self, deck: u8, path: Option<String>) {
        let enabled = {
            let mut cfg = self.config.write();
            match &path {
                Some(p) => {
                    cfg.hid_paths.insert(deck, p.clone());
                }
                None => {
                    cfg.hid_paths.remove(&deck);
                }
            }
            cfg.enabled
        };
        if enabled {
            let length = self.engine.snapshot(deck).length_ms;
            self.hid.bind(deck, path, "CDJ", length);
        }
    }

    /// Load audio for a virtual deck from a file, or a tone matching the sample track.
    pub fn ensure_audio_for_sim(&self, player: &SimulatedPlayer) -> Result<(), String> {
        if !self.is_enabled() {
            return Ok(());
        }
        let Some(track_i) = player.track else {
            self.engine.unload(player.number);
            self.sources.lock().remove(&player.number);
            return Ok(());
        };
        match self.sources.lock().get(&player.number) {
            // Already playing this sample track's tone, or a file loaded for it.
            Some(DeckSource::Tone(i)) if *i == track_i => return Ok(()),
            Some(DeckSource::File) => return Ok(()),
            _ => {}
        }
        let track = sample_tracks()
            .get(track_i)
            .ok_or_else(|| "unknown sample track".to_string())?;
        let duration_ms = track
            .metadata
            .as_ref()
            .map(|m| i64::from(m.duration) * 1000)
            .unwrap_or(60_000);
        let hz = 220.0 * (track_i as f32 + 1.0);
        let pcm = Pcm::tone(48_000, duration_ms, hz);
        self.engine.load(player.number, pcm);
        self.sources
            .lock()
            .insert(player.number, DeckSource::Tone(track_i));
        self.hid.set_length(player.number, duration_ms);
        Ok(())
    }

    /// Load a rekordbox (or other) audio file onto a DVS deck.
    pub fn load_file(&self, deck: u8, path: &Path) -> Result<(), String> {
        if !self.is_enabled() {
            return Err("Turn on DVS / Performance mode first.".into());
        }
        let pcm = decode_file(path)?;
        let length = pcm.duration_ms();
        self.engine.load(deck, pcm);
        self.sources.lock().insert(deck, DeckSource::File);
        self.hid.set_length(deck, length);
        Ok(())
    }

    /// Push a virtual deck's transport into the audio engine (and HID output).
    pub fn apply_sim_state(&self, player: &SimulatedPlayer) {
        if !self.is_enabled() {
            return;
        }
        let _ = self.ensure_audio_for_sim(player);
        self.engine
            .seek_ms(player.number, player.position_ms as i64);
        self.engine.set_playing(player.number, player.playing);
        let speed = beat_link::util::pitch_to_multiplier(beat_link::util::percentage_to_pitch(
            player.pitch_percent,
        ));
        self.engine.set_speed(player.number, speed);
        self.push_hid_output(player);
    }

    /// After the GUI seeks a virtual deck, keep audio on the same spot.
    pub fn on_sim_seek(&self, deck: u8, position_ms: f64, playing: bool, pitch_percent: f64) {
        if !self.is_enabled() {
            return;
        }
        self.engine.seek_ms(deck, position_ms as i64);
        self.engine.set_playing(deck, playing);
        self.engine.set_speed(
            deck,
            beat_link::util::pitch_to_multiplier(beat_link::util::percentage_to_pitch(
                pitch_percent,
            )),
        );
    }

    fn push_hid_output(&self, player: &SimulatedPlayer) {
        let snap = self.engine.snapshot(player.number);
        let bpm = player
            .track_data()
            .and_then(|t| t.metadata.as_ref().map(|m| f64::from(m.tempo) / 100.0))
            .unwrap_or(120.0)
            * player.pitch_percent.mul_add(0.01, 1.0);
        self.hid.set_output(
            player.number,
            OutputReport {
                playing: player.playing,
                cued: !player.playing,
                sync: player.synced,
                master: player.master,
                slip: false,
                reverse: false,
                vinyl_mode: true,
                elapsed_ms: snap.position_ms.max(0) as u32,
                length_ms: snap.length_ms.max(0) as u32,
                bpm,
                pitch_percent: player.pitch_percent,
            },
        );
    }

    fn handle_hid(&self, event: BridgeEvent, simulator: &Simulator) {
        match event {
            BridgeEvent::Seek { deck, position_ms } => {
                simulator.update(deck, |p| {
                    p.position_ms = position_ms as f64;
                });
                self.engine.seek_ms(deck, position_ms);
            }
            BridgeEvent::PlayPause { deck } => {
                simulator.update(deck, |p| {
                    p.playing = !p.playing;
                });
                if let Some(p) = simulator.player(deck) {
                    self.apply_sim_state(&p);
                }
            }
            BridgeEvent::Cue { deck } => {
                simulator.update(deck, |p| {
                    p.playing = false;
                    p.position_ms = 0.0;
                });
                self.engine.set_playing(deck, false);
                self.engine.seek_ms(deck, 0);
            }
            BridgeEvent::Status(msg) => log::info!("DVS HID: {msg}"),
        }
    }

    fn start_playhead_sync(&self) {
        if self.sync_running.swap(true, Ordering::SeqCst) {
            return;
        }
        let weak = self.me.lock().clone();
        thread::Builder::new()
            .name("DVS playhead sync".into())
            .spawn(move || {
                while let Some(dvs) = weak.upgrade() {
                    if !dvs.sync_running.load(Ordering::SeqCst) || !dvs.is_enabled() {
                        break;
                    }
                    for deck in dvs.engine.decks() {
                        let snap = dvs.engine.snapshot(deck);
                        if !snap.loaded {
                            continue;
                        }
                        dvs.simulator.update(deck, |p| {
                            if snap.playing {
                                p.position_ms = snap.position_ms as f64;
                                p.playing = true;
                            } else if p.playing && !snap.playing {
                                p.playing = false;
                                p.position_ms = snap.position_ms as f64;
                            }
                        });
                        if let Some(p) = dvs.simulator.player(deck) {
                            dvs.push_hid_output(&p);
                        }
                    }
                    thread::sleep(Duration::from_millis(30));
                }
            })
            .ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    #[test]
    fn seek_moves_engine_playhead_without_audio_device() {
        let events = Arc::new(StdMutex::new(Vec::new()));
        let e = events.clone();
        let sim = Simulator::start(Arc::new(move |ev| e.lock().unwrap().push(ev)));
        let dvs = Dvs::new(sim.clone());
        dvs.config.write().enabled = true;
        let n = sim.add_player().unwrap();
        sim.update(n, |p| {
            p.track = Some(0);
            p.position_ms = 0.0;
        });
        let player = sim.player(n).unwrap();
        dvs.ensure_audio_for_sim(&player).unwrap();
        dvs.on_sim_seek(n, 12_345.0, false, 0.0);
        let snap = dvs.engine.snapshot(n);
        assert!(snap.loaded);
        assert!((snap.position_ms - 12_345).abs() < 20);
        let needle = hid::ms_to_needle(snap.position_ms, snap.length_ms);
        let back = hid::needle_to_ms(needle, snap.length_ms);
        assert!(
            (back - snap.position_ms).abs() < 800,
            "needle {needle} → {back} ms, want ~{}",
            snap.position_ms
        );
        sim.stop();
    }

    #[test]
    fn changing_the_sample_track_reloads_its_tone() {
        let sim = Simulator::start(Arc::new(|_: crate::simulator::SimEvent| {}));
        let dvs = Dvs::new(sim.clone());
        dvs.config.write().enabled = true;
        let n = sim.add_player().unwrap();
        let length_of =
            |i: usize| i64::from(sample_tracks()[i].metadata.as_ref().unwrap().duration) * 1000;
        assert_ne!(length_of(0), length_of(1));
        for track in [0, 1, 0] {
            sim.update(n, |p| p.track = Some(track));
            dvs.ensure_audio_for_sim(&sim.player(n).unwrap()).unwrap();
            let length = dvs.engine.snapshot(n).length_ms;
            assert!(
                (length - length_of(track)).abs() < 5,
                "track {track}: {length} ms"
            );
        }
        sim.stop();
    }
}
