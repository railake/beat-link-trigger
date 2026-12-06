//! End-to-end tests of the Opus Quad compatibility modes on the loopback interface.
//! A fake Opus Quad at 127.0.0.3 announces itself as `OPUS-QUAD`, sends status for
//! its decks using raw deck numbers 9-12, and (in rekordbox lighting mode) answers
//! phrase-analysis requests with fragmented metadata packets, the way the hardware
//! does. Track data must come from attached metadata archives, since the Opus Quad
//! has no dbserver.
#![cfg(target_os = "linux")]

use beat_link::archive::{self, testing, ArchiveDatabase};
use beat_link::network::{self, InterfaceAddress, NetworkConfig, Ports};
use beat_link::packets::{CdjStatus, CdjStatusBuilder, TrackSourceSlot, TrackType};
use beat_link::util::{self, PacketType};
use beat_link::{CompatibilityMode, ProDjLink, TrackData, VirtualCdjSettings};
use std::fs;
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

const OPUS: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 3);
const OBSERVER: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 4);
const US: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 1);

fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("beat-link-opus-test-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn wait_for<F: Fn() -> bool>(timeout: Duration, f: F) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if f() {
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }
    false
}

fn opus_keep_alive() -> Vec<u8> {
    let mut p = vec![0u8; 0x36];
    p[..10].copy_from_slice(&util::MAGIC_HEADER);
    p[0x0a] = PacketType::DeviceKeepAlive.protocol_value();
    p[0x0c..0x0c + archive::OPUS_NAME.len()].copy_from_slice(archive::OPUS_NAME.as_bytes());
    p[0x20] = 0x01;
    p[0x21] = 0x02;
    p[0x23] = 0x36;
    p[0x24] = 9;
    p[0x26..0x2c].copy_from_slice(&[2, 0, 0, 0, 0, 3]);
    p[0x2c..0x30].copy_from_slice(&OPUS.octets());
    p
}

/// A status packet for an Opus Quad deck (1-4), reporting the raw track id it uses.
fn opus_status(deck: u8, raw_id: u32, packet_number: u32, zero_flags: bool) -> Vec<u8> {
    let mut bytes = CdjStatusBuilder {
        device_name: archive::OPUS_NAME.into(),
        device_number: deck + 8,
        track_source_player: deck + 8,
        track_source_slot: TrackSourceSlot::UsbSlot,
        track_type: TrackType::Rekordbox,
        rekordbox_id: raw_id,
        bpm: 12500,
        beat_number: Some(5),
        beat_within_bar: 1,
        playing: true,
        on_air: true,
        packet_number,
        ..Default::default()
    }
    .build_bytes();
    if zero_flags {
        // The Opus Quad sometimes sends a zero status flag byte.
        bytes[CdjStatus::STATUS_FLAGS] = 0;
    }
    bytes
}

/// Split a PSSI section into the fragmented metadata packets the Opus Quad sends.
fn pssi_packets(deck: u8, raw_id: u32, pssi: &[u8]) -> Vec<Vec<u8>> {
    let chunks: Vec<&[u8]> = pssi.chunks(40).collect();
    chunks
        .iter()
        .enumerate()
        .map(|(i, chunk)| {
            let mut p = vec![0u8; 0x34];
            p[..10].copy_from_slice(&util::MAGIC_HEADER);
            p[0x0a] = PacketType::OpusMetadata.protocol_value();
            p[0x0b..0x0b + archive::OPUS_NAME.len()].copy_from_slice(archive::OPUS_NAME.as_bytes());
            p[0x21] = deck + 8;
            p[0x25] = 10; // PSSI
            p[0x28..0x2c].copy_from_slice(&raw_id.to_be_bytes());
            p[0x31] = i as u8;
            p[0x33] = chunks.len() as u8;
            p.extend_from_slice(chunk);
            if i == chunks.len() - 1 {
                p.extend_from_slice(&[0; 7]); // padding the receiver must trim
            }
            p
        })
        .collect()
}

fn network(ports: Ports, broadcast: Ipv4Addr) -> NetworkConfig {
    NetworkConfig {
        ports,
        bind_address: Ipv4Addr::UNSPECIFIED,
        forced_interface: Some(InterfaceAddress {
            interface_name: "lo".into(),
            address: US,
            prefix_length: 8,
            broadcast,
            hardware_address: Some([2, 0, 0, 0, 0, 1]),
            index: None,
        }),
    }
}

fn settings() -> VirtualCdjSettings {
    VirtualCdjSettings {
        device_name: "Rust Trigger".into(),
        device_number: 0,
        claim_interval: Duration::from_millis(20),
        self_assignment_watch_period: Duration::from_millis(200),
        device_wait: Duration::from_secs(5),
        announce_interval_ms: 200,
        ..Default::default()
    }
}

fn track_updates(link: &ProDjLink) -> mpsc::Receiver<(u8, Arc<TrackData>)> {
    let (tx, rx) = mpsc::channel();
    link.metadata_finder.track_update.add(move |u| {
        if let Some(d) = &u.data {
            let _ = tx.send((u.player, d.clone()));
        }
    });
    rx
}

#[test]
fn rekordbox_lighting_mode_matches_tracks_by_phrase_analysis() {
    let dir = temp_dir("lighting");
    let usb = dir.join("usb");
    testing::write_usb(&usb, 3);
    let blm = dir.join("usb.blm");
    archive::create_archive(&usb, &blm, |_, _| true).unwrap();

    let ports = Ports {
        announcement: 48000,
        beat: 48001,
        update: 48002,
    };
    let link = ProDjLink::new(network(ports, OBSERVER));
    let info = link.archives.attach(2, &blm).unwrap();
    assert_eq!(info.database, ArchiveDatabase::DeviceSql);

    // Watch what we broadcast, standing in for the rest of the network.
    let observer_announcements =
        network::bind_udp(SocketAddrV4::new(OBSERVER, ports.announcement)).unwrap();
    observer_announcements
        .set_read_timeout(Some(Duration::from_millis(200)))
        .unwrap();
    let observer_updates = network::bind_udp(SocketAddrV4::new(OBSERVER, ports.update)).unwrap();
    observer_updates
        .set_read_timeout(Some(Duration::from_millis(200)))
        .unwrap();
    let lighting_requested = Arc::new(AtomicBool::new(false));
    let running = Arc::new(AtomicBool::new(true));
    {
        let (requested, r) = (lighting_requested.clone(), running.clone());
        thread::spawn(move || {
            let mut buf = [0u8; 1500];
            while r.load(Ordering::SeqCst) {
                if let Ok((len, _)) = observer_updates.recv_from(&mut buf) {
                    if len == 296
                        && buf[0x0a] == 0x11
                        && &buf[0x0b..0x14] == b"rekordbox"
                        && buf[0x2c..0x30] == US.octets()
                    {
                        requested.store(true, Ordering::SeqCst);
                    }
                }
            }
        });
    }
    let announced_as_rekordbox = Arc::new(AtomicBool::new(false));
    {
        let (seen, r) = (announced_as_rekordbox.clone(), running.clone());
        thread::spawn(move || {
            let mut buf = [0u8; 1500];
            while r.load(Ordering::SeqCst) {
                if let Ok((len, _)) = observer_announcements.recv_from(&mut buf) {
                    if len == 0x36
                        && buf[0x0a] == 0x06
                        && &buf[0x0c..0x15] == b"rekordbox"
                        && buf[0x24] == 0x17
                    {
                        seen.store(true, Ordering::SeqCst);
                    }
                }
            }
        });
    }

    // The fake Opus Quad: deck 1 has track 3 loaded but reports a meaningless id. It
    // only sends status once asked by a rekordbox lighting request, and answers PSSI
    // requests with the phrase analysis of the loaded track.
    let opus = Arc::new(network::bind_udp(SocketAddrV4::new(OPUS, ports.update)).unwrap());
    opus.set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    let pssi_requests = Arc::new(AtomicU32::new(0));
    {
        let (opus, r, requested, pssi_requests) = (
            opus.clone(),
            running.clone(),
            lighting_requested.clone(),
            pssi_requests.clone(),
        );
        thread::spawn(move || {
            let announcer = UdpSocket::bind(SocketAddrV4::new(OPUS, 0)).unwrap();
            let mut packet_number = 0;
            let mut buf = [0u8; 1500];
            while r.load(Ordering::SeqCst) {
                let _ = announcer.send_to(
                    &opus_keep_alive(),
                    SocketAddrV4::new(US, ports.announcement),
                );
                if requested.load(Ordering::SeqCst) {
                    packet_number += 1;
                    let zero_flags = packet_number % 4 == 0;
                    let _ = opus.send_to(
                        &opus_status(1, 31337, packet_number, zero_flags),
                        SocketAddrV4::new(US, ports.update),
                    );
                }
                while let Ok((len, from)) = opus.recv_from(&mut buf) {
                    if len == 0x2c && buf[0x0a] == 0x55 && &buf[0x0b..0x14] == b"rekordbox" {
                        pssi_requests.fetch_add(1, Ordering::SeqCst);
                        for p in pssi_packets(1, 31337, &testing::pssi_for(3)) {
                            let _ = opus.send_to(&p, from);
                        }
                    }
                }
                thread::sleep(Duration::from_millis(50));
            }
        });
    }

    let rx = track_updates(&link);
    link.go_online(settings()).expect("went online");
    assert!(link.is_online());
    assert_eq!(link.virtual_cdj.mode(), CompatibilityMode::OpusLighting);
    assert!(link.archives.is_active());
    assert_eq!(link.virtual_cdj.device_number(), 0x17);
    assert_eq!(link.virtual_cdj.device_name(), "rekordbox");
    assert!(
        link.virtual_cdj.set_sending_status(true).is_err(),
        "cannot send status posing as rekordbox"
    );

    // The four decks are fanned out of the single Opus Quad announcement.
    assert!(wait_for(Duration::from_secs(3), || link
        .device_finder
        .current_devices()
        .len()
        == 4));
    assert!(wait_for(Duration::from_secs(3), || announced_as_rekordbox
        .load(Ordering::SeqCst)));
    assert!(wait_for(Duration::from_secs(3), || lighting_requested
        .load(Ordering::SeqCst)));

    // Status arrives for deck 1; once the phrase analysis is matched, the track is
    // identified as track 3 in the archive for USB 2.
    assert!(wait_for(Duration::from_secs(5), || {
        link.virtual_cdj
            .latest_cdj_status(1)
            .is_some_and(|s| s.rekordbox_id == 3 && s.track_source_player == 2)
    }));
    assert!(pssi_requests.load(Ordering::SeqCst) >= 1);
    let status = link.virtual_cdj.latest_cdj_status(1).unwrap();
    assert_eq!(status.track_source_slot, TrackSourceSlot::UsbSlot);
    assert!(
        status.is_local_usb_loaded(),
        "an archive is attached for the slot"
    );
    // Packets with zeroed flags have them recovered from the last good packet.
    assert!(wait_for(Duration::from_secs(3), || {
        link.virtual_cdj
            .latest_cdj_status(1)
            .is_some_and(|s| s.status_flags_replayed && s.is_playing())
    }));

    let (player, data) = rx
        .recv_timeout(Duration::from_secs(10))
        .expect("archive metadata delivered");
    assert_eq!(player, 1);
    let md = data.metadata.as_ref().unwrap();
    assert_eq!(md.title, "Archived Track 3");
    assert_eq!(md.artist_label(), "Archive Artist");
    assert_eq!(data.beat_grid.as_ref().unwrap().beat_count(), 128);
    assert!(data.song_structure.is_some());

    // Removing the archive forgets the track data.
    link.archives.detach(2);
    assert!(wait_for(Duration::from_secs(3), || link
        .metadata_finder
        .latest_track_data(1)
        .is_none()));

    running.store(false, Ordering::SeqCst);
    link.go_offline();
    assert!(!link.is_online());
    assert_eq!(link.virtual_cdj.mode(), CompatibilityMode::Standard);
    assert!(!link.archives.is_active());
    assert_eq!(
        link.virtual_cdj.device_name(),
        "Rust Trigger",
        "normal keep-alive restored"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(feature = "device-library-plus")]
#[test]
fn device_library_plus_mode_looks_up_ids_in_the_database() {
    let dir = temp_dir("dlp");
    let usb = dir.join("usb");
    testing::write_usb(&usb, 1);
    testing::write_device_library_plus(&usb, "opus-test-key");
    let blm = dir.join("usb.blm");
    archive::create_archive(&usb, &blm, |_, _| true).unwrap();

    let ports = Ports {
        announcement: 49000,
        beat: 49001,
        update: 49002,
    };
    let link = ProDjLink::new(network(ports, US));
    link.archives.set_database_key(Some("opus-test-key".into()));
    assert_eq!(
        link.archives.attach(1, &blm).unwrap().database,
        ArchiveDatabase::DeviceLibraryPlus
    );

    let running = Arc::new(AtomicBool::new(true));
    {
        let r = running.clone();
        thread::spawn(move || {
            let socket = UdpSocket::bind(SocketAddrV4::new(OPUS, 0)).unwrap();
            let mut packet_number = 0;
            while r.load(Ordering::SeqCst) {
                let _ = socket.send_to(
                    &opus_keep_alive(),
                    SocketAddrV4::new(US, ports.announcement),
                );
                packet_number += 1;
                let _ = socket.send_to(
                    &opus_status(3, 4242, packet_number, false),
                    SocketAddrV4::new(US, ports.update),
                );
                thread::sleep(Duration::from_millis(100));
            }
        });
    }

    let rx = track_updates(&link);
    link.go_online(settings()).expect("went online");
    assert_eq!(link.virtual_cdj.mode(), CompatibilityMode::OpusDatabase);
    assert!(link.archives.is_active());
    let number = link.virtual_cdj.device_number();
    assert!(
        (5..16).contains(&number),
        "claimed a normal device number, got {number}"
    );

    // Deck 3 reports the Device Library Plus id directly; the source is always USB 1.
    assert!(wait_for(Duration::from_secs(3), || link
        .virtual_cdj
        .latest_cdj_status(3)
        .is_some()));
    let status = link.virtual_cdj.latest_cdj_status(3).unwrap();
    assert_eq!(status.rekordbox_id, 4242);
    assert_eq!(status.track_source_player, 1);

    let (player, data) = rx
        .recv_timeout(Duration::from_secs(10))
        .expect("database metadata delivered");
    assert_eq!(player, 3);
    let md = data.metadata.as_ref().unwrap();
    assert_eq!(md.title, "Library Plus Track");
    assert_eq!(md.artist_label(), "Plus Artist");

    running.store(false, Ordering::SeqCst);
    link.go_offline();
    assert_eq!(link.virtual_cdj.mode(), CompatibilityMode::Standard);
    let _ = fs::remove_dir_all(&dir);
}
