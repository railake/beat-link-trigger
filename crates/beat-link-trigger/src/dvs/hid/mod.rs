//! USB HID talk to Pioneer CDJs in controller (Performance) mode.
//!
//! The CDJ must be put into LINK CONTROL / USB MIDI (or HID) mode and connected
//! over USB — either straight to the Mac or through a DJM that forwards HID.
//! Without that, DVS mode still plays audio in Beat Link Trigger; only the
//! physical player's needle pad and time display stay quiet.

pub mod control;
pub mod handshake;

pub use control::{ms_to_needle, needle_to_ms, InputReport, OutputReport, NEEDLE_STEPS};
pub use handshake::{Manufacturer, SEED_A};

use control::{InputReport as In, OutputReport as Out};
use handshake::{build_challenge, build_response, contract, read_tlv, Manufacturer as Mfr};
use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Pioneer (0x08E4) and AlphaTheta (0x2B73) USB vendor IDs.
const VENDOR_IDS: [u16; 2] = [0x08E4, 0x2B73];
/// hidapi reads the first byte written as the report ID; 0 means the device
/// does not number its reports, and hidapi drops that byte before sending.
/// The CDJ's reports start with a real 0x00 byte, so writes need one more.
const NO_REPORT_ID: u8 = 0x00;
/// The size handshake reports are padded to (swiftb0y's dumps are 64 bytes wide).
const AUTH_REPORT_LEN: usize = 64;
/// How often the list of attached HID devices is re-read.
const REFRESH_EVERY: Duration = Duration::from_secs(1);
/// How long to wait before trying again to open a device that would not open
/// (or failed while open).
const RETRY_OPEN_AFTER: Duration = Duration::from_secs(2);
/// The most input reports read from one device per pass.
const MAX_READS_PER_PASS: usize = 64;

/// A HID device we can open for DVS control.
#[derive(Debug, Clone)]
pub struct HidDeviceInfo {
    pub path: String,
    pub vendor_id: u16,
    pub product_id: u16,
    pub product: String,
    pub manufacturer: String,
}

/// List Pioneer/AlphaTheta HID interfaces currently attached.
pub fn list_devices() -> Result<Vec<HidDeviceInfo>, String> {
    let api = hidapi::HidApi::new().map_err(|e| format!("HID init: {e}"))?;
    let mut out = Vec::new();
    for info in api.device_list() {
        if !VENDOR_IDS.contains(&info.vendor_id()) {
            continue;
        }
        out.push(HidDeviceInfo {
            path: info.path().to_string_lossy().into_owned(),
            vendor_id: info.vendor_id(),
            product_id: info.product_id(),
            product: info.product_string().unwrap_or("").to_string(),
            manufacturer: info.manufacturer_string().unwrap_or("").to_string(),
        });
    }
    Ok(out)
}

/// Something the HID thread wants the DVS service to do to a software deck.
#[derive(Debug, Clone)]
pub enum HidEvent {
    /// Needle pad sought to this position (ms).
    Seek {
        deck: u8,
        position_ms: i64,
    },
    PlayPause {
        deck: u8,
    },
    Cue {
        deck: u8,
    },
    /// Device connected or handshake finished.
    Status(String),
}

type Sink = Arc<dyn Fn(HidEvent) + Send + Sync>;

struct BoundDeck {
    device_path: String,
    length_ms: i64,
    last_needle: Option<u16>,
    last_play: bool,
    last_cue: bool,
    authenticated: bool,
    product: String,
}

/// The HID thread's devices: those open, and those waiting to be retried.
struct OpenDevices {
    open: BTreeMap<String, hidapi::HidDevice>,
    /// When a path that would not open (or stopped reading) may be tried again.
    retry_at: BTreeMap<String, Instant>,
    /// When the attached-device list was last re-read.
    refreshed: Instant,
}

/// Polls open HID CDJs and forwards needle / transport into software decks.
pub struct HidBridge {
    running: AtomicBool,
    bindings: Mutex<BTreeMap<u8, BoundDeck>>,
    outputs: Mutex<BTreeMap<u8, Out>>,
    sink: Sink,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl HidBridge {
    pub fn new(sink: Sink) -> Arc<Self> {
        Arc::new(HidBridge {
            running: AtomicBool::new(false),
            bindings: Mutex::new(BTreeMap::new()),
            outputs: Mutex::new(BTreeMap::new()),
            sink,
            thread: Mutex::new(None),
        })
    }

    pub fn start(self: &Arc<Self>) {
        if self.running.swap(true, Ordering::SeqCst) {
            return;
        }
        let bridge = Arc::clone(self);
        let handle = thread::Builder::new()
            .name("DVS HID bridge".into())
            .spawn(move || bridge.run())
            .expect("spawn DVS HID bridge");
        *self.thread.lock() = Some(handle);
    }

    pub fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
        if let Some(handle) = self.thread.lock().take() {
            let _ = handle.join();
        }
        self.bindings.lock().clear();
    }

    /// Bind software deck `deck` to the first matching HID path (or clear with `None`).
    pub fn bind(&self, deck: u8, device_path: Option<String>, product: &str, length_ms: i64) {
        let mut bindings = self.bindings.lock();
        match device_path {
            Some(path) => {
                bindings.insert(
                    deck,
                    BoundDeck {
                        device_path: path,
                        length_ms,
                        last_needle: None,
                        last_play: false,
                        last_cue: false,
                        authenticated: false,
                        product: product.to_string(),
                    },
                );
            }
            None => {
                bindings.remove(&deck);
            }
        }
    }

    pub fn set_length(&self, deck: u8, length_ms: i64) {
        if let Some(b) = self.bindings.lock().get_mut(&deck) {
            b.length_ms = length_ms;
        }
    }

    /// Push LED / time state the CDJ should show for this deck.
    pub fn set_output(&self, deck: u8, report: Out) {
        self.outputs.lock().insert(deck, report);
    }

    fn run(self: Arc<Self>) {
        let Ok(mut api) = hidapi::HidApi::new() else {
            (self.sink)(HidEvent::Status("Unable to open the HID API.".into()));
            return;
        };
        let mut devices = OpenDevices {
            open: BTreeMap::new(),
            retry_at: BTreeMap::new(),
            refreshed: Instant::now(),
        };
        while self.running.load(Ordering::SeqCst) {
            let bindings: Vec<(u8, String)> = self
                .bindings
                .lock()
                .iter()
                .map(|(d, b)| (*d, b.device_path.clone()))
                .collect();
            self.open_bound(&mut api, &mut devices, &bindings);
            let failed = self.service(&devices.open, &bindings);
            for path in failed {
                // Drop the dead handle; it is reopened once the retry delay passes.
                devices.open.remove(&path);
                devices
                    .retry_at
                    .insert(path, Instant::now() + RETRY_OPEN_AFTER);
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// Open the bound devices that are not open yet. A path that will not open
    /// is retried every [`RETRY_OPEN_AFTER`] and reported only the first time,
    /// and the device list is re-read at most every [`REFRESH_EVERY`]. (A saved
    /// path can be gone for good: macOS paths change when a device is replugged.)
    fn open_bound(
        &self,
        api: &mut hidapi::HidApi,
        devices: &mut OpenDevices,
        bindings: &[(u8, String)],
    ) {
        let now = Instant::now();
        for (deck, path) in bindings {
            let waiting = devices.retry_at.get(path).is_some_and(|&t| now < t);
            if devices.open.contains_key(path) || waiting {
                continue;
            }
            if now.duration_since(devices.refreshed) >= REFRESH_EVERY {
                let _ = api.refresh_devices();
                devices.refreshed = now;
            }
            match open_by_path(api, path) {
                Ok(dev) => {
                    let _ = dev.set_blocking_mode(false);
                    devices.open.insert(path.clone(), dev);
                    devices.retry_at.remove(path);
                    (self.sink)(HidEvent::Status(format!("Opened HID for deck {deck}.")));
                }
                Err(e) => {
                    let first = devices
                        .retry_at
                        .insert(path.clone(), now + RETRY_OPEN_AFTER)
                        .is_none();
                    if first {
                        (self.sink)(HidEvent::Status(format!(
                            "Deck {deck}: open HID failed: {e}"
                        )));
                    }
                }
            }
        }
        let bound = |path: &String| bindings.iter().any(|(_, p)| p == path);
        devices.open.retain(|path, _| bound(path));
        devices.retry_at.retain(|path, _| bound(path));
    }

    /// Read every queued report from each open device and send it our output
    /// report. Returns the paths whose reads failed (unplugged, usually).
    fn service(
        &self,
        open: &BTreeMap<String, hidapi::HidDevice>,
        bindings: &[(u8, String)],
    ) -> Vec<String> {
        let mut failed = Vec::new();
        for (deck, path) in bindings {
            let Some(dev) = open.get(path) else { continue };
            let mut buf = [0u8; 64];
            let mut read_ok = true;
            for _ in 0..MAX_READS_PER_PASS {
                match dev.read_timeout(&mut buf, 0) {
                    Ok(0) => break,
                    Ok(n) => self.handle_input(*deck, &buf[..n], dev),
                    Err(e) => {
                        (self.sink)(HidEvent::Status(format!(
                            "Deck {deck}: HID read failed ({e}); will reopen."
                        )));
                        read_ok = false;
                        break;
                    }
                }
            }
            if !read_ok {
                failed.push(path.clone());
                continue;
            }
            if let Some(out) = self.outputs.lock().get(deck).cloned() {
                let _ = dev.write(&with_report_id(&out.encode()));
            }
        }
        failed
    }

    fn handle_input(&self, deck: u8, bytes: &[u8], dev: &hidapi::HidDevice) {
        // Handshake packets use extended headers; control reports are type 0x20.
        if is_auth_packet(bytes) {
            self.handle_auth(deck, bytes, dev);
            return;
        }
        let Some(input) = In::parse(bytes) else {
            return;
        };
        let mut bindings = self.bindings.lock();
        let Some(bound) = bindings.get_mut(&deck) else {
            return;
        };

        if input.needle_touched {
            if bound.last_needle != Some(input.needle) {
                bound.last_needle = Some(input.needle);
                let ms = needle_to_ms(input.needle, bound.length_ms);
                drop(bindings);
                (self.sink)(HidEvent::Seek {
                    deck,
                    position_ms: ms,
                });
                return;
            }
        } else {
            bound.last_needle = None;
        }

        if input.play_pause && !bound.last_play {
            bound.last_play = true;
            drop(bindings);
            (self.sink)(HidEvent::PlayPause { deck });
            return;
        }
        bound.last_play = input.play_pause;

        if input.cue && !bound.last_cue {
            bound.last_cue = true;
            drop(bindings);
            (self.sink)(HidEvent::Cue { deck });
            return;
        }
        bound.last_cue = input.cue;
    }

    fn handle_auth(&self, deck: u8, bytes: &[u8], dev: &hidapi::HidDevice) {
        let payload = auth_payload(bytes);
        let Some((ty, value, _)) = read_tlv(payload) else {
            return;
        };
        let mfr = Mfr::NativeInstruments;
        match ty {
            0x11 => {
                let packet = build_challenge(mfr);
                let _ = write_auth(dev, &packet);
                (self.sink)(HidEvent::Status(format!(
                    "Deck {deck}: HID handshake challenge sent."
                )));
            }
            0x13 => {
                let product = {
                    let mut rest = value;
                    let mut product = String::from("CDJ-2000NXS2");
                    let mut seed_e = Vec::new();
                    while let Some((t, v, next)) = read_tlv(rest) {
                        match t {
                            0x02 => product = String::from_utf8_lossy(v).into_owned(),
                            0x03 => seed_e = contract(v).unwrap_or_default(),
                            _ => {}
                        }
                        rest = next;
                        if rest.is_empty() {
                            break;
                        }
                    }
                    let Some(packet) = build_response(mfr, &product, &seed_e) else {
                        (self.sink)(HidEvent::Status(format!(
                            "Deck {deck}: no vendor ID for {product}."
                        )));
                        return;
                    };
                    let _ = write_auth(dev, &packet);
                    product
                };
                if let Some(b) = self.bindings.lock().get_mut(&deck) {
                    b.product = product;
                    b.authenticated = true;
                }
                (self.sink)(HidEvent::Status(format!(
                    "Deck {deck}: HID handshake response sent."
                )));
            }
            0x15 => {
                if let Some(b) = self.bindings.lock().get_mut(&deck) {
                    b.authenticated = true;
                }
                (self.sink)(HidEvent::Status(format!("Deck {deck}: HID authenticated.")));
            }
            _ => {}
        }
    }
}

/// Whether a packet is handshake traffic: it carries the extended header's
/// 0xF0 type at byte 0 or (after the leading 0x00) byte 1. Control reports have
/// 0x20 at byte 1, whatever values their other bytes hold.
fn is_auth_packet(bytes: &[u8]) -> bool {
    bytes.first() == Some(&0xF0) || bytes.get(1) == Some(&0xF0)
}

/// The TLV after a handshake packet's extended header (`[00] F0 00 01 00 0n`).
fn auth_payload(bytes: &[u8]) -> &[u8] {
    let start = if bytes.first() == Some(&0xF0) { 5 } else { 6 };
    bytes.get(start..).unwrap_or(&[])
}

/// A report as hidapi's `write` wants it: our report-ID byte, then the report.
fn with_report_id(report: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(report.len() + 1);
    out.push(NO_REPORT_ID);
    out.extend_from_slice(report);
    out
}

/// A host handshake packet as swiftb0y's dumps show it: `00 F0`, then
/// `00 01 00 01` for the 0x12 challenge or `00 01 00 02` for the 0x14
/// response, then the TLV; padded to [`AUTH_REPORT_LEN`] but never cut short.
/// Ready for hidapi (the report-ID byte comes first).
fn auth_packet(tlv: &[u8]) -> Vec<u8> {
    let last = if tlv.first() == Some(&0x14) {
        0x02
    } else {
        0x01
    };
    let mut report = vec![0x00, 0xF0, 0x00, 0x01, 0x00, last];
    report.extend_from_slice(tlv);
    if report.len() < AUTH_REPORT_LEN {
        report.resize(AUTH_REPORT_LEN, 0);
    }
    with_report_id(&report)
}

fn open_by_path(api: &hidapi::HidApi, path: &str) -> Result<hidapi::HidDevice, String> {
    for info in api.device_list() {
        if info.path().to_string_lossy() == path {
            return info.open_device(api).map_err(|e| e.to_string());
        }
    }
    Err(format!("HID path not found: {path}"))
}

fn write_auth(dev: &hidapi::HidDevice, tlv: &[u8]) -> Result<(), String> {
    let packet = auth_packet(tlv);
    let report_len = packet.len() - 1;
    if report_len > AUTH_REPORT_LEN {
        // The published dumps show no way to split a message, so send it whole.
        log::debug!(
            "DVS HID: handshake stage {:#04x} is a {report_len}-byte report (over {AUTH_REPORT_LEN})",
            tlv.first().copied().unwrap_or(0)
        );
    }
    dev.write(&packet).map(|_| ()).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use control::CONTROL_REPORT_LEN;

    #[test]
    fn handshake_packets_carry_the_documented_headers_and_are_never_cut() {
        let challenge = auth_packet(&build_challenge(Mfr::NativeInstruments));
        assert_eq!(
            &challenge[..8],
            &[0x00, 0x00, 0xF0, 0x00, 0x01, 0x00, 0x01, 0x12]
        );
        assert_eq!(
            challenge.len(),
            1 + AUTH_REPORT_LEN,
            "padded to a full report"
        );

        let tlv = build_response(Mfr::NativeInstruments, "CDJ-2000NXS2", &[1, 2, 3, 4]).unwrap();
        assert_eq!(tlv.len(), 68);
        let response = auth_packet(&tlv);
        assert_eq!(
            &response[..8],
            &[0x00, 0x00, 0xF0, 0x00, 0x01, 0x00, 0x02, 0x14]
        );
        assert_eq!(
            response.len(),
            1 + 6 + tlv.len(),
            "longer than 64, sent whole"
        );
        assert_eq!(&response[7..], &tlv[..]);
    }

    #[test]
    fn handshake_payloads_start_after_the_extended_header() {
        let with_lead = [0x00, 0xF0, 0x00, 0x01, 0x00, 0x01, 0x11, 0x02];
        assert!(is_auth_packet(&with_lead));
        assert_eq!(auth_payload(&with_lead), &[0x11, 0x02]);
        let without_lead = [0xF0, 0x00, 0x01, 0x00, 0x01, 0x13, 0x02];
        assert!(is_auth_packet(&without_lead));
        assert_eq!(auth_payload(&without_lead), &[0x13, 0x02]);
        assert!(auth_payload(&[0xF0, 0x00]).is_empty());
    }

    #[test]
    fn control_reports_holding_handshake_stage_bytes_stay_control() {
        let mut report = [0u8; CONTROL_REPORT_LEN];
        report[0x01] = 0x20;
        report[0x04] = 1; // needle touched
        report[0x13] = 0x11; // rotary encoder
        report[0x15] = 0x13; // tempo slider
        report[0x17] = 0x15; // jog position
        report[0x1B] = 0x13; // needle position 19
        assert!(!is_auth_packet(&report));
        let input = In::parse(&report).unwrap();
        assert!(input.needle_touched);
        assert_eq!(input.needle, 0x13);
    }

    #[test]
    fn output_reports_keep_their_leading_zero_through_hidapi() {
        let written = with_report_id(&Out::default().encode());
        assert_eq!(written.len(), 1 + CONTROL_REPORT_LEN);
        assert_eq!(&written[..3], &[NO_REPORT_ID, 0x00, 0x21]);
    }
}
