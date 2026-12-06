//! # beat-link
//!
//! A Rust implementation of the Pioneer Pro DJ Link protocol, ported from the Java
//! [beat-link](https://github.com/Deep-Symmetry/beat-link) library that Beat Link
//! Trigger is built on. It lets a program join a DJ Link network as a virtual player,
//! watch what the real players are doing, retrieve track metadata, beat grids,
//! cues, waveforms and phrase analysis, and act as a tempo master.
//!
//! The main entry point is [`ProDjLink`], which owns and wires together the
//! individual components (device finder, beat finder, virtual CDJ, metadata finder
//! and time finder) that are singletons in the Java implementation.

pub mod archive;
pub mod beat_finder;
pub mod clock;
pub mod data;
pub mod dbserver;
pub mod device_finder;
pub mod link_export;
pub mod listeners;
pub mod media_settings;
pub mod menu_loader;
pub mod metadata_finder;
pub mod metronome;
pub mod network;
pub mod nfs;
pub mod packets;
pub mod pdb;
pub mod player_number;
pub mod player_settings;
pub mod time_finder;
pub mod util;
pub mod virtual_cdj;

pub use archive::{ArchiveInfo, MetadataArchives};
pub use beat_finder::BeatFinder;
pub use device_finder::DeviceFinder;
pub use link_export::{LinkExport, LinkExportError, LinkExportState};
pub use metadata_finder::{MetadataFinder, TrackData, TrackUpdate};
pub use network::NetworkConfig;
pub use packets::{
    Beat, CdjStatus, DeviceAnnouncement, DeviceUpdate, MixerStatus, PrecisePosition,
};
pub use time_finder::TimeFinder;
pub use virtual_cdj::{CompatibilityMode, VirtualCdj, VirtualCdjError, VirtualCdjSettings};

use std::sync::Arc;

/// All the protocol components, wired together.
pub struct ProDjLink {
    pub device_finder: Arc<DeviceFinder>,
    pub beat_finder: Arc<BeatFinder>,
    pub virtual_cdj: Arc<VirtualCdj>,
    pub metadata_finder: Arc<MetadataFinder>,
    pub time_finder: Arc<TimeFinder>,
    /// Metadata archives describing the media in an Opus Quad's USB slots.
    pub archives: Arc<MetadataArchives>,
}

impl ProDjLink {
    /// Build the components with a network configuration (use `Default` for real use).
    pub fn new(config: NetworkConfig) -> Arc<ProDjLink> {
        let device_finder = DeviceFinder::new(config);
        let beat_finder = BeatFinder::new(device_finder.clone());
        let virtual_cdj = VirtualCdj::new(device_finder.clone(), beat_finder.clone());
        let metadata_finder = MetadataFinder::new(device_finder.clone(), virtual_cdj.clone());
        let time_finder = TimeFinder::new(&virtual_cdj, &beat_finder, metadata_finder.clone());
        let archives = virtual_cdj.archives();
        // The XDJ-AZ reports which channels are on the air in beat packets, so make sure
        // we are listening for them once one shows up. Only while we are online, so a
        // late announcement arriving as we go offline cannot restart the BeatFinder.
        let bf = Arc::downgrade(&beat_finder);
        let vcdj = Arc::downgrade(&virtual_cdj);
        device_finder
            .device_found
            .add(move |a: &DeviceAnnouncement| {
                let online = vcdj.upgrade().is_some_and(|v| v.is_running());
                if a.is_xdj_az() && online {
                    if let Some(bf) = bf.upgrade() {
                        if !bf.is_running() {
                            if let Err(e) = bf.start() {
                                log::error!(
                                    "Unable to start BeatFinder in presence of XDJ-AZ: {e}"
                                );
                            }
                        }
                    }
                }
            });
        Arc::new(ProDjLink {
            device_finder,
            beat_finder,
            virtual_cdj,
            metadata_finder,
            time_finder,
            archives,
        })
    }

    /// Go online: start finding devices, join as a virtual CDJ, and start the
    /// beat, metadata and time finders. Blocks until a device number is claimed.
    pub fn go_online(&self, settings: VirtualCdjSettings) -> Result<(), VirtualCdjError> {
        self.virtual_cdj.configure(settings);
        self.device_finder.start()?;
        self.virtual_cdj.start()?;
        self.beat_finder.start()?;
        self.metadata_finder.start();
        self.time_finder.start();
        Ok(())
    }

    /// Go offline, stopping everything.
    pub fn go_offline(&self) {
        self.time_finder.stop();
        self.metadata_finder.stop();
        self.virtual_cdj.stop();
        self.beat_finder.stop();
        self.device_finder.stop();
    }

    /// Whether we are online.
    pub fn is_online(&self) -> bool {
        self.virtual_cdj.is_running()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn an_xdj_az_seen_while_offline_does_not_start_the_beat_finder() {
        let link = ProDjLink::new(NetworkConfig {
            ports: crate::network::Ports {
                announcement: 48180,
                beat: 48181,
                update: 48182,
            },
            bind_address: Ipv4Addr::LOCALHOST,
            forced_interface: None,
        });
        // As when a late announcement is processed while we go offline.
        link.device_finder.process_announcement(DeviceAnnouncement {
            address: Ipv4Addr::new(127, 0, 0, 20),
            timestamp: crate::clock::current_time_millis(),
            name: crate::packets::XDJ_AZ_NAME.into(),
            number: 1,
            bytes: Vec::new(),
        });
        assert!(!link.beat_finder.is_running());
        link.beat_finder.stop();
    }
}
