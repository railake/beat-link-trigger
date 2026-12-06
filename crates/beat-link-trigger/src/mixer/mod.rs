//! Watching a DJM mixer: every fader, knob, button and effect it reports over its
//! USB MIDI output, combined with the on-air report it sends over DJ Link.
//!
//! The mixer's MIDI input is found by name (any input named after a DJM) and
//! reopened if it goes away; another input can be chosen instead. Messages are
//! decoded with the [`profiles::Profile`] for the model, which is recognized from
//! the port name or the mixer's DJ Link name, or chosen by hand.

pub mod model;
pub mod profiles;

pub use model::{Knob, LinkReport, Logged, MixerState, Param, Reading, MAX_CHANNELS, NO_OPTION};
pub use profiles::Profile;

use beat_link::network::RawPacket;
use crossbeam_channel::{Receiver, Sender};
use parking_lot::{Mutex, RwLock};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How often the list of MIDI inputs is checked for the mixer appearing or leaving.
#[cfg_attr(not(feature = "midi"), allow(dead_code))]
const SCAN_INTERVAL: Duration = Duration::from_secs(2);

/// Which MIDI input to listen to.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum PortChoice {
    /// The first input named after a DJM mixer.
    #[default]
    Auto,
    /// A particular input, by name.
    Named(String),
    /// Do not listen.
    Off,
}

/// Which mixer's message map to decode with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProfileChoice {
    /// From the port name, else the mixer's DJ Link name.
    #[default]
    Auto,
    Model(&'static str),
}

/// How the MIDI connection is doing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Connection {
    /// Built without MIDI support.
    Unavailable,
    /// Listening is switched off.
    Off,
    /// Waiting for a mixer's MIDI input to appear.
    Searching,
    Connected {
        port: String,
    },
    Failed {
        port: String,
        error: String,
    },
}

/// What the MIDI thread and the rest of the app share.
struct Inner {
    state: RwLock<MixerState>,
    profile: RwLock<&'static Profile>,
    profile_choice: RwLock<ProfileChoice>,
    port_choice: RwLock<PortChoice>,
    connection: RwLock<Connection>,
    ports: RwLock<Vec<String>>,
}

impl Inner {
    /// Decide which profile applies, and forget the controls if it changed (they
    /// were decoded with another mixer's map).
    fn resolve_profile(&self) {
        let chosen = match *self.profile_choice.read() {
            ProfileChoice::Model(model) => profiles::find(model),
            ProfileChoice::Auto => {
                let port = match &*self.connection.read() {
                    Connection::Connected { port } => profiles::detect(port),
                    _ => None,
                };
                port.or_else(|| {
                    self.state
                        .read()
                        .link
                        .as_ref()
                        .and_then(|l| profiles::detect(&l.mixer_name))
                })
            }
        }
        .unwrap_or_else(profiles::fallback);
        let mut current = self.profile.write();
        if !std::ptr::eq(*current, chosen) {
            log::info!("Decoding mixer MIDI as a {}", chosen.model);
            *current = chosen;
            self.state.write().clear_controls();
        }
    }

    /// Handle bytes from the MIDI input (one or more messages).
    #[cfg_attr(not(feature = "midi"), allow(dead_code))]
    fn receive(&self, micros: u64, bytes: &[u8]) {
        let profile = *self.profile.read();
        let now = Instant::now();
        let mut state = self.state.write();
        split_midi(bytes, |message| {
            state.apply_midi(profile, message, micros, now)
        });
    }
}

/// Watches the mixer. Cheap to create; nothing is opened until [`MixerMonitor::start`].
pub struct MixerMonitor {
    inner: Arc<Inner>,
    /// Wakes the MIDI thread early (after a choice changes). Dropping it ends the thread.
    wake: Mutex<Option<Sender<()>>>,
}

impl Default for MixerMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl MixerMonitor {
    pub fn new() -> Self {
        let initial = if cfg!(feature = "midi") {
            Connection::Off
        } else {
            Connection::Unavailable
        };
        MixerMonitor {
            inner: Arc::new(Inner {
                state: RwLock::new(MixerState::default()),
                profile: RwLock::new(profiles::fallback()),
                profile_choice: RwLock::new(ProfileChoice::Auto),
                port_choice: RwLock::new(PortChoice::Auto),
                connection: RwLock::new(initial),
                ports: RwLock::new(Vec::new()),
            }),
            wake: Mutex::new(None),
        }
    }

    /// Start looking for the mixer's MIDI input (once; later calls do nothing).
    pub fn start(&self) {
        let mut wake = self.wake.lock();
        if wake.is_some() || !cfg!(feature = "midi") {
            return;
        }
        let (tx, rx) = crossbeam_channel::unbounded();
        *wake = Some(tx);
        *self.inner.connection.write() = Connection::Searching;
        let inner = self.inner.clone();
        if let Err(e) = std::thread::Builder::new()
            .name("mixer-midi".into())
            .spawn(move || run(inner, rx))
        {
            log::error!("Unable to start watching the mixer's MIDI: {e}");
            *self.inner.connection.write() = Connection::Failed {
                port: String::new(),
                error: e.to_string(),
            };
        }
    }

    fn poke(&self) {
        if let Some(tx) = self.wake.lock().as_ref() {
            let _ = tx.send(());
        }
    }

    /// A copy of everything known about the mixer.
    pub fn snapshot(&self) -> MixerState {
        self.inner.state.read().clone()
    }

    /// When a MIDI message last arrived (cheaper than a snapshot).
    pub fn last_message(&self) -> Option<Instant> {
        self.inner.state.read().last_message
    }

    pub fn profile(&self) -> &'static Profile {
        *self.inner.profile.read()
    }

    pub fn profile_choice(&self) -> ProfileChoice {
        *self.inner.profile_choice.read()
    }

    pub fn set_profile_choice(&self, choice: ProfileChoice) {
        *self.inner.profile_choice.write() = choice;
        self.inner.resolve_profile();
    }

    pub fn port_choice(&self) -> PortChoice {
        self.inner.port_choice.read().clone()
    }

    pub fn set_port_choice(&self, choice: PortChoice) {
        *self.inner.port_choice.write() = choice;
        self.poke();
    }

    pub fn connection(&self) -> Connection {
        self.inner.connection.read().clone()
    }

    /// The MIDI inputs seen at the last scan.
    pub fn ports(&self) -> Vec<String> {
        self.inner.ports.read().clone()
    }

    /// Look at a packet from the DJ Link beat port; mixers' on-air reports are kept.
    pub fn observe_link_packet(&self, packet: &RawPacket) {
        if packet.bytes.len() <= 0x0a || packet.bytes[0x0a] != 0x03 {
            return;
        }
        let renamed = {
            let mut state = self.inner.state.write();
            let before = state.link.as_ref().map(|l| l.mixer_name.clone());
            state.apply_link_packet(&packet.bytes, Instant::now());
            state.link.as_ref().map(|l| &l.mixer_name) != before.as_ref()
        };
        if renamed {
            self.inner.resolve_profile();
        }
    }
}

/// Whether a MIDI input looks like a supported mixer's.
pub fn is_mixer_port(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    profiles::detect(name).is_some() || upper.contains("DJM") || upper.contains("XONE")
}

#[cfg(feature = "midi")]
fn run(inner: Arc<Inner>, wake: Receiver<()>) {
    let mut open: Option<(String, midir::MidiInputConnection<()>)> = None;
    loop {
        let names = list_inputs();
        if let Some((name, _)) = &open {
            if !names.contains(name) {
                log::info!("The mixer's MIDI input {name} has gone away.");
                open = None;
            }
        }
        let target = match &*inner.port_choice.read() {
            PortChoice::Off => None,
            PortChoice::Named(name) => Some(name.clone()),
            PortChoice::Auto => names.iter().find(|n| is_mixer_port(n)).cloned(),
        };
        *inner.ports.write() = names;
        let current = open.as_ref().map(|(name, _)| name.clone());
        if current != target {
            open = None;
            let status = match &target {
                None if *inner.port_choice.read() == PortChoice::Off => Connection::Off,
                None => Connection::Searching,
                Some(name) => match connect(&inner, name) {
                    Ok(connection) => {
                        log::info!("Listening to mixer MIDI from {name}.");
                        open = Some((name.clone(), connection));
                        Connection::Connected { port: name.clone() }
                    }
                    Err(error) => Connection::Failed {
                        port: name.clone(),
                        error,
                    },
                },
            };
            if let Connection::Failed { port, error } = &status {
                if *inner.connection.read() != status {
                    log::warn!("Unable to open the MIDI input {port}: {error}");
                }
            }
            *inner.connection.write() = status;
            inner.resolve_profile();
        }
        match wake.recv_timeout(SCAN_INTERVAL) {
            Ok(()) | Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
        }
    }
}

#[cfg(not(feature = "midi"))]
fn run(_inner: Arc<Inner>, _wake: Receiver<()>) {}

#[cfg(feature = "midi")]
fn list_inputs() -> Vec<String> {
    match midir::MidiInput::new("Beat Link Trigger") {
        Ok(input) => input
            .ports()
            .iter()
            .filter_map(|p| input.port_name(p).ok())
            .collect(),
        Err(e) => {
            log::warn!("Unable to list MIDI inputs: {e}");
            Vec::new()
        }
    }
}

#[cfg(feature = "midi")]
fn connect(inner: &Arc<Inner>, name: &str) -> Result<midir::MidiInputConnection<()>, String> {
    let mut input = midir::MidiInput::new("Beat Link Trigger").map_err(|e| e.to_string())?;
    // The clock gives the Beat FX tempo.
    input.ignore(midir::Ignore::None);
    let port = input
        .ports()
        .into_iter()
        .find(|p| input.port_name(p).ok().as_deref() == Some(name))
        .ok_or_else(|| "no longer present".to_string())?;
    let receiver = inner.clone();
    input
        .connect(
            &port,
            "mixer",
            move |micros, bytes, _| receiver.receive(micros, bytes),
            (),
        )
        .map_err(|e| e.to_string())
}

/// The number of data bytes after a status byte.
fn data_length(status: u8) -> usize {
    match status & 0xf0 {
        0xc0 | 0xd0 => 1,
        0xf0 => match status {
            0xf1 | 0xf3 => 1,
            0xf2 => 2,
            _ => 0,
        },
        _ => 2,
    }
}

/// Split a buffer from a MIDI driver into messages, following running status
/// and real-time bytes interleaved anywhere. System exclusive messages are
/// skipped.
pub fn split_midi(bytes: &[u8], mut each: impl FnMut(&[u8])) {
    let mut running: Option<u8> = None;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b >= 0xf8 {
            each(&bytes[i..=i]);
            i += 1;
            continue;
        }
        if b == 0xf0 {
            i = bytes[i..]
                .iter()
                .position(|&x| x == 0xf7)
                .map_or(bytes.len(), |p| i + p + 1);
            running = None;
            continue;
        }
        let (status, start) = if b & 0x80 != 0 {
            (b, i + 1)
        } else if let Some(s) = running {
            (s, i)
        } else {
            i += 1; // stray data byte
            continue;
        };
        running = (status < 0xf0).then_some(status);
        let mut message = [status, 0, 0];
        let mut length = 1;
        let mut j = start;
        while length <= data_length(status) && j < bytes.len() {
            match bytes[j] {
                // Real-time bytes may fall inside another message.
                realtime @ 0xf8..=0xff => each(&[realtime]),
                data @ 0x00..=0x7f => {
                    message[length] = data;
                    length += 1;
                }
                _ => break,
            }
            j += 1;
        }
        if length == data_length(status) + 1 {
            each(&message[..length]);
        }
        i = j;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(bytes: &[u8]) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        split_midi(bytes, |m| out.push(m.to_vec()));
        out
    }

    #[test]
    fn splits_running_status_and_realtime_bytes() {
        assert_eq!(
            split(&[0xb0, 17, 5, 18, 6]),
            vec![vec![0xb0, 17, 5], vec![0xb0, 18, 6]]
        );
        assert_eq!(
            split(&[0xb0, 17, 0xf8, 5]),
            vec![vec![0xf8], vec![0xb0, 17, 5]]
        );
        assert_eq!(
            split(&[0xf0, 1, 2, 0xf7, 0x90, 3, 127]),
            vec![vec![0x90, 3, 127]]
        );
        assert_eq!(
            split(&[0xb0, 17]),
            Vec::<Vec<u8>>::new(),
            "incomplete messages are dropped"
        );
    }

    #[test]
    fn link_packets_choose_the_profile_when_midi_cannot() {
        let monitor = MixerMonitor::new();
        let mut bytes = vec![0u8; 0x35];
        bytes[0x0a] = 0x03;
        bytes[0x0b..0x11].copy_from_slice(b"DJM-A9");
        monitor.observe_link_packet(&RawPacket {
            port: 50001,
            address: std::net::Ipv4Addr::LOCALHOST,
            interface: None,
            bytes,
        });
        assert_eq!(monitor.profile().model, "DJM-A9");
        monitor.set_profile_choice(ProfileChoice::Model("DJM-V10"));
        assert_eq!(monitor.profile().model, "DJM-V10");
    }

    #[test]
    fn mixer_ports_are_recognized() {
        assert!(is_mixer_port("DJM-A9"));
        assert!(is_mixer_port("DJM-750MK2"));
        assert!(is_mixer_port("Xone:96 MIDI"));
        assert!(!is_mixer_port("IAC Driver Bus 1"));
    }
}
