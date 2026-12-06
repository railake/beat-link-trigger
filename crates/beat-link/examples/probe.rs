//! Join a real DJ Link network and report what every device sends, to diagnose
//! compatibility problems with particular players and mixers.
//!
//! ```text
//! cargo run --release -p beat-link --example probe -- [SECONDS] [--verbose]
//!     [--number N | --standard] [--dump FILE]
//! ```
//!
//! `--number N` claims a specific device number and `--standard` a free player
//! number (1-4, highest first) instead of 7 or above, still sending no status;
//! `--dump FILE` writes every packet received, one hex line each, for offline
//! analysis.
//!
//! It goes online as an ordinary virtual CDJ (device number 7 or above, sending no
//! status and no commands), then prints the first raw packet of every kind and length
//! from each device, changes in player flags, mixer status and channels on air, and
//! finally packet counts and rates. Nothing is ever sent to the players other than
//! the keep-alives every Beat Link program sends.

use beat_link::network::RawPacket;
use beat_link::packets::DeviceUpdate;
use beat_link::{network, ProDjLink, VirtualCdjSettings};
use parking_lot::Mutex;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Write;
use std::sync::Arc;
use std::time::{Duration, Instant};

struct StderrLogger {
    verbose: bool,
}

impl log::Log for StderrLogger {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level()
            <= if self.verbose {
                log::Level::Debug
            } else {
                log::Level::Info
            }
    }
    fn log(&self, r: &log::Record) {
        if self.enabled(r.metadata()) {
            eprintln!("[{}] {}", r.level(), r.args());
        }
    }
    fn flush(&self) {}
}

/// What the probe has seen so far.
#[derive(Default)]
struct Seen {
    first: BTreeMap<(u8, &'static str, usize), String>,
    counts: BTreeMap<(u8, &'static str), u64>,
    flags: HashMap<u8, String>,
    mixer: HashMap<u8, Vec<u8>>,
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn elapsed(start: Instant) -> String {
    format!("{:7.2}s", start.elapsed().as_secs_f64())
}

fn record(
    seen: &Mutex<Seen>,
    start: Instant,
    number: u8,
    kind: &'static str,
    name: &str,
    bytes: &[u8],
) {
    let mut s = seen.lock();
    *s.counts.entry((number, kind)).or_default() += 1;
    if let std::collections::btree_map::Entry::Vacant(slot) =
        s.first.entry((number, kind, bytes.len()))
    {
        let text = hex(bytes);
        println!(
            "{} first {kind} from #{number} {name} (0x{:x} bytes):\n    {text}",
            elapsed(start),
            bytes.len()
        );
        slot.insert(text);
    }
}

fn describe_update(seen: &Mutex<Seen>, start: Instant, update: &DeviceUpdate) {
    match update {
        DeviceUpdate::Cdj(s) => {
            record(
                seen,
                start,
                s.device_number(),
                "cdj-status",
                s.device_name(),
                &s.header.bytes,
            );
            let summary = format!(
                "playing={} on_air={} master={} synced={} track={}:{:?}:{} bpm={:.2} pitch={:+.2}% beat={} fw={}",
                s.is_playing(),
                s.is_on_air(),
                s.is_tempo_master(),
                s.is_synced(),
                s.track_source_player,
                s.track_source_slot,
                s.rekordbox_id,
                f64::from(s.bpm) / 100.0,
                beat_link::util::pitch_to_percentage(s.pitch),
                s.beat_number_or_negative(),
                s.firmware_version
            );
            let mut guard = seen.lock();
            let changed = guard.flags.get(&s.device_number()).map(|old| {
                // Ignore the beat number, which changes constantly.
                old.split(" beat=").next() != summary.split(" beat=").next()
            });
            if changed.unwrap_or(true) {
                println!(
                    "{} player #{} {}: {summary}",
                    elapsed(start),
                    s.device_number(),
                    s.device_name()
                );
                guard.flags.insert(s.device_number(), summary);
            }
        }
        DeviceUpdate::Mixer(m) => {
            record(
                seen,
                start,
                m.device_number(),
                "mixer-status",
                &m.header.device_name,
                &m.header.bytes,
            );
            let mut guard = seen.lock();
            if guard.mixer.get(&m.device_number()) != Some(&m.header.bytes) {
                println!(
                    "{} mixer #{} {}: master={} synced={} bpm={:.2} pitch={:+.2}% bb={} handoff={:?} raw[0x20..]={}",
                    elapsed(start),
                    m.device_number(),
                    m.header.device_name,
                    m.is_tempo_master(),
                    m.is_synced(),
                    f64::from(m.bpm) / 100.0,
                    beat_link::util::pitch_to_percentage(m.pitch),
                    m.beat_within_bar(),
                    m.device_master_is_being_yielded_to(),
                    hex(&m.header.bytes[0x20..])
                );
                guard
                    .mixer
                    .insert(m.device_number(), m.header.bytes.clone());
            }
        }
        _ => {}
    }
}

fn interface_name(index: u32) -> String {
    network::interface_addresses()
        .into_iter()
        .find(|a| a.index == Some(index))
        .map(|a| a.interface_name)
        .unwrap_or_else(|| format!("#{index}"))
}

fn option_value<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
}

/// Write every received packet to a file, and report unrecognized packet types.
fn tap_raw_packets(link: &ProDjLink, start: Instant, dump: Option<&str>) {
    let file = dump.map(|path| {
        Arc::new(Mutex::new(
            std::fs::File::create(path).expect("create dump file"),
        ))
    });
    let unknown: Arc<Mutex<BTreeSet<(u16, u8, usize)>>> = Arc::default();
    let tap = move |p: &RawPacket| {
        if let Some(f) = &file {
            let _ = writeln!(
                f.lock(),
                "{:.4} {} {} {}",
                start.elapsed().as_secs_f64(),
                p.port,
                p.address,
                hex(&p.bytes)
            );
        }
        if p.bytes.len() > 0x0a
            && beat_link::util::validate_header(&p.bytes, p.port).is_none()
            && unknown
                .lock()
                .insert((p.port, p.bytes[0x0a], p.bytes.len()))
        {
            println!(
                "{} unrecognized packet type 0x{:02x} on port {} from {} (0x{:x} bytes):\n    {}",
                elapsed(start),
                p.bytes[0x0a],
                p.port,
                p.address,
                p.bytes.len(),
                hex(&p.bytes)
            );
        }
    };
    let tap = Arc::new(tap);
    let t = tap.clone();
    link.device_finder.raw_packet.add(move |p| t(p));
    let t = tap.clone();
    link.beat_finder.raw_packet.add(move |p| t(p));
    link.virtual_cdj.raw_packet.add(move |p| tap(p));
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let verbose = args.iter().any(|a| a == "--verbose");
    let seconds: u64 = args.iter().find_map(|a| a.parse().ok()).unwrap_or(30);
    let number: u8 = option_value(&args, "--number")
        .and_then(|n| n.parse().ok())
        .unwrap_or(0);
    let standard = args.iter().any(|a| a == "--standard");
    let logger: &'static StderrLogger = Box::leak(Box::new(StderrLogger { verbose }));
    log::set_logger(logger).expect("logger");
    log::set_max_level(log::LevelFilter::Debug);

    println!("Interfaces:");
    for line in network::describe_interfaces() {
        println!("    {line}");
    }

    let start = Instant::now();
    let link = ProDjLink::new(Default::default());
    let seen = Arc::new(Mutex::new(Seen::default()));
    tap_raw_packets(&link, start, option_value(&args, "--dump"));

    let finder = Arc::downgrade(&link.device_finder);
    link.device_finder.device_found.add(move |a| {
        let heard_on: Vec<String> = finder
            .upgrade()
            .map(|f| f.interfaces_hearing(a.address))
            .unwrap_or_default()
            .into_iter()
            .map(interface_name)
            .collect();
        println!(
            "{} found {a:?} heard on {heard_on:?}\n    keep-alive: {}",
            elapsed(start),
            hex(&a.bytes)
        );
    });
    link.device_finder
        .device_lost
        .add(move |a| println!("{} lost {a:?}", elapsed(start)));
    let s = seen.clone();
    link.virtual_cdj
        .update
        .add(move |u| describe_update(&s, start, u));
    let s = seen.clone();
    link.beat_finder.beat.add(move |b| {
        record(
            &s,
            start,
            b.device_number(),
            "beat",
            b.device_name(),
            &b.header.bytes,
        )
    });
    let s = seen.clone();
    link.beat_finder.precise_position.add(move |p| {
        record(
            &s,
            start,
            p.device_number(),
            "precise-position",
            &p.header.device_name,
            &p.header.bytes,
        )
    });
    let last_on_air: Arc<Mutex<Option<BTreeSet<u8>>>> = Arc::default();
    link.beat_finder.on_air.add(move |channels| {
        let mut last = last_on_air.lock();
        if last.as_ref() != Some(channels) {
            println!("{} channels on air: {channels:?}", elapsed(start));
            *last = Some(channels.clone());
        }
    });
    link.metadata_finder.track_update.add(move |u| {
        if let Some(d) = &u.data {
            let title = d.metadata.as_ref().map(|m| m.title.as_str()).unwrap_or("(no metadata)");
            let artist = d.metadata.as_ref().and_then(|m| m.artist.as_ref()).map(|a| a.label.as_str()).unwrap_or("");
            println!(
                "{} track data for player {}: {:?} \"{title}\" by \"{artist}\"; beat grid {}, cues {}, waveform {}, phrases {}, art {}",
                elapsed(start),
                u.player,
                d.reference,
                d.beat_grid.as_ref().map(|g| g.beat_count()).unwrap_or(0),
                d.cue_list.as_ref().map(|c| c.entries.len()).unwrap_or(0),
                d.detail.is_some(),
                d.song_structure.is_some(),
                d.artwork.as_ref().map(Vec::len).unwrap_or(0)
            );
        }
    });
    link.virtual_cdj.master_changed.add(move |m| {
        println!(
            "{} tempo master is now {:?}",
            elapsed(start),
            m.as_ref()
                .map(|u| (u.device_number(), u.device_name().to_string()))
        )
    });

    let settings = VirtualCdjSettings {
        device_wait: Duration::from_secs(15),
        device_number: number,
        use_standard_player_number: standard,
        ..Default::default()
    };
    if let Err(e) = link.go_online(settings) {
        eprintln!("Unable to go online: {e}");
        std::process::exit(1);
    }
    println!(
        "{} online as device #{} on {:?} (broadcast {:?}); interfaces receiving DJ Link packets {:?}",
        elapsed(start),
        link.virtual_cdj.device_number(),
        link.virtual_cdj.local_address(),
        link.virtual_cdj.broadcast_address(),
        link.virtual_cdj.matching_interfaces()
    );
    std::thread::sleep(Duration::from_secs(seconds));

    println!("\nPacket counts over {seconds} s:");
    for ((number, kind), count) in &seen.lock().counts {
        println!(
            "    #{number:<3} {kind:<17} {count:>6}  ({:.1}/s)",
            *count as f64 / seconds as f64
        );
    }
    let unreachable = link.virtual_cdj.find_unreachable_players();
    if !unreachable.is_empty() {
        println!("Unreachable players: {unreachable:?}");
    }
    link.go_offline();
}
