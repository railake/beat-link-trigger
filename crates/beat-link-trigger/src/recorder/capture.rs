//! Audio input for set recordings, using cpal (Core Audio, WASAPI or ALSA).
//!
//! The audio callback converts the chosen channels to `f32` and pushes them into a
//! realtime-safe ring buffer; it never allocates, locks or touches the disk. A
//! writer thread drains the buffer (see `session`). The callback also keeps the
//! level meters, a clip count, the time signal was last heard, and the number of
//! frames the device has delivered, which is the recording's clock.
//!
//! Some USB audio interfaces (a DJM-A9 on macOS, for one) skip whole stretches of
//! audio when the USB connection is struggling, delivering far fewer frames than
//! their sample rate promises. Each buffer's capture time shows where that happened,
//! so the callback fills the gap with silence: the recording then stays as long as
//! the set, and the tracklist's times still match the audio.

use super::InputDevice;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    FromSample, SampleFormat, SizedSample, StreamConfig, SupportedStreamConfig,
    SupportedStreamConfigRange,
};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Seconds of audio the ring buffer holds if the writer falls behind.
const RING_SECONDS: usize = 10;
/// Samples at or above this level count as clipped.
const CLIP_LEVEL: f32 = 0.999;
/// Samples above this level (about -100 dBFS) count as signal rather than silence.
const SIGNAL_FLOOR: f32 = 1.0e-5;
/// Sample rates worth offering in the settings.
const COMMON_RATES: [u32; 4] = [44_100, 48_000, 88_200, 96_000];
/// The shortest jump in capture times counted as skipped audio; anything smaller is
/// timing jitter. A jump must also be at least one whole buffer long.
const MIN_GAP_SECONDS: f64 = 0.02;
/// Longer jumps (the computer slept, or a nonsense timestamp) are not filled in.
const MAX_GAP_SECONDS: f64 = 60.0;
/// How far an early capture time pulls the gap detector's reference back, as a
/// share of a buffer: enough to follow any real clock difference (a hundredth of a
/// percent at most), little enough that one early timestamp is not mistaken for a
/// gap after it.
const CATCH_UP: f64 = 0.01;

/// What to capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureSpec<'a> {
    /// The input's name; `None` for the system default input.
    pub device: Option<&'a str>,
    /// The first channel to record, counting from 1.
    pub first_channel: u16,
    /// 1 (mono) or 2 (stereo).
    pub channels: u16,
    /// The sample rate; `None` for the device's own rate.
    pub sample_rate: Option<u32>,
    /// When no rate is requested, the highest rate wanted (MP3 tops out at 48 kHz).
    pub max_rate: Option<u32>,
}

/// State shared between the audio callback and the rest of the recorder.
#[derive(Debug, Default)]
pub struct CaptureShared {
    /// Frames the device has delivered, including any that were dropped.
    pub frames: AtomicU64,
    /// Frames lost because the ring buffer was full.
    pub dropped: AtomicU64,
    /// Frames the input skipped (see [`GapDetector`]), recorded as silence.
    pub skipped: AtomicU64,
    /// How many times the input skipped audio.
    pub gaps: AtomicU64,
    /// Peak level of each channel since the meters were last read (as `f32` bits).
    peaks: [AtomicU32; 2],
    /// Samples at full scale.
    pub clipped: AtomicU64,
    /// The value of `frames` when signal was last heard.
    pub last_signal: AtomicU64,
    /// Buffer overruns and underruns the host reported.
    pub xruns: AtomicU64,
    /// Set when the input stops for good (for example, it was unplugged).
    pub failed: AtomicBool,
    pub error: Mutex<Option<String>>,
}

impl CaptureShared {
    /// The peak level of each channel since the last call.
    pub fn take_peaks(&self) -> [f32; 2] {
        [0, 1].map(|c| f32::from_bits(self.peaks[c].swap(0, Ordering::Relaxed)))
    }
}

/// An open audio input.
pub struct Capture {
    stream: Option<cpal::Stream>,
    pub device_name: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub first_channel: u16,
    pub shared: Arc<CaptureShared>,
    consumer: Option<rtrb::Consumer<f32>>,
}

/// The name used for a device in settings and menus.
fn device_name(device: &cpal::Device) -> String {
    device
        .description()
        .map(|d| d.name().to_string())
        .unwrap_or_else(|_| "Unknown audio input".to_string())
}

fn is_supported(format: SampleFormat) -> bool {
    use SampleFormat::*;
    matches!(
        format,
        I8 | I16 | I24 | I32 | U8 | U16 | U24 | U32 | F32 | F64
    )
}

/// The audio inputs on this computer.
pub fn input_devices() -> Result<Vec<InputDevice>, String> {
    let host = cpal::default_host();
    let default_name = host.default_input_device().map(|d| device_name(&d));
    let mut result = Vec::new();
    for device in host
        .input_devices()
        .map_err(|e| format!("Unable to list audio inputs: {e}"))?
    {
        let Ok(configs) = device.supported_input_configs() else {
            continue;
        };
        let configs: Vec<SupportedStreamConfigRange> = configs
            .filter(|c| is_supported(c.sample_format()))
            .collect();
        let Some(channels) = configs.iter().map(|c| c.channels()).max() else {
            continue;
        };
        let name = device_name(&device);
        if result.iter().any(|d: &InputDevice| d.name == name) {
            continue;
        }
        result.push(InputDevice {
            is_default: default_name.as_deref() == Some(name.as_str()),
            default_rate: device
                .default_input_config()
                .map(|c| c.sample_rate())
                .unwrap_or(48_000),
            sample_rates: COMMON_RATES
                .into_iter()
                .filter(|r| {
                    configs
                        .iter()
                        .any(|c| c.min_sample_rate() <= *r && *r <= c.max_sample_rate())
                })
                .collect(),
            name,
            channels,
        });
    }
    Ok(result)
}

fn find_device(host: &cpal::Host, name: Option<&str>) -> Result<cpal::Device, String> {
    let Some(name) = name else {
        return host
            .default_input_device()
            .ok_or_else(|| "This computer has no audio input.".to_string());
    };
    let devices: Vec<cpal::Device> = host
        .input_devices()
        .map_err(|e| format!("Unable to list audio inputs: {e}"))?
        .collect();
    let names: Vec<String> = devices.iter().map(device_name).collect();
    let lower = name.to_lowercase();
    let index = names
        .iter()
        .position(|n| n == name)
        .or_else(|| names.iter().position(|n| n.to_lowercase() == lower))
        .or_else(|| names.iter().position(|n| n.to_lowercase().contains(&lower)));
    match index {
        Some(i) => Ok(devices
            .into_iter()
            .nth(i)
            .expect("index from the same list")),
        None => Err(format!(
            "The audio input \"{name}\" is not connected. Inputs available: {}.",
            names.join(", ")
        )),
    }
}

/// Pick a stream configuration with enough channels at the wanted rate, preferring
/// the device's own default layout and format, then floating point.
fn choose_config(
    device: &cpal::Device,
    name: &str,
    spec: &CaptureSpec,
) -> Result<SupportedStreamConfig, String> {
    let need = spec.first_channel + spec.channels - 1;
    let default = device
        .default_input_config()
        .map_err(|e| format!("{name}: {e}"))?;
    let ranges: Vec<SupportedStreamConfigRange> = device
        .supported_input_configs()
        .map_err(|e| format!("{name}: {e}"))?
        .filter(|c| is_supported(c.sample_format()))
        .collect();
    let offers = |rate: u32| {
        ranges.iter().any(|c| {
            c.channels() >= need && c.min_sample_rate() <= rate && rate <= c.max_sample_rate()
        })
    };
    let rate = match (spec.sample_rate, spec.max_rate) {
        (Some(rate), _) => rate,
        (None, Some(max)) if default.sample_rate() > max => [48_000, 44_100]
            .into_iter()
            .find(|r| *r <= max && offers(*r))
            .unwrap_or(default.sample_rate()),
        (None, _) => default.sample_rate(),
    };
    let best = ranges
        .iter()
        .filter(|c| {
            c.channels() >= need && c.min_sample_rate() <= rate && rate <= c.max_sample_rate()
        })
        .min_by_key(|c| {
            let not_default =
                c.channels() != default.channels() || c.sample_format() != default.sample_format();
            (
                not_default,
                c.sample_format() != SampleFormat::F32,
                c.channels(),
            )
        });
    if let Some(config) = best.and_then(|c| c.try_with_sample_rate(rate)) {
        return Ok(config);
    }
    let max_channels = ranges.iter().map(|c| c.channels()).max().unwrap_or(0);
    if max_channels < need {
        let what = if spec.channels == 1 {
            format!("channel {need}")
        } else {
            format!("channels {}-{need}", spec.first_channel)
        };
        return Err(format!(
            "{name} has {max_channels} input channel{}, so it cannot record {what}.",
            if max_channels == 1 { "" } else { "s" }
        ));
    }
    let rates: Vec<String> = COMMON_RATES
        .into_iter()
        .filter(|r| offers(*r))
        .map(|r| r.to_string())
        .collect();
    Err(format!(
        "{name} cannot record at {rate} Hz (it offers {} Hz).",
        rates.join(", ")
    ))
}

impl Capture {
    /// Open an input and start capturing.
    pub fn open(spec: &CaptureSpec) -> Result<Capture, String> {
        if spec.first_channel == 0 || !matches!(spec.channels, 1 | 2) {
            return Err("Choose a mono or stereo pair of input channels, counting from 1.".into());
        }
        let host = cpal::default_host();
        let device = find_device(&host, spec.device)?;
        let name = device_name(&device);
        let supported = choose_config(&device, &name, spec)?;
        let format = supported.sample_format();
        let config: StreamConfig = supported.config();
        let sample_rate = config.sample_rate;
        let routing = Routing {
            device_channels: usize::from(config.channels),
            first: usize::from(spec.first_channel - 1),
            channels: usize::from(spec.channels),
        };
        let capacity = sample_rate as usize * routing.channels * RING_SECONDS;
        let (producer, consumer) = rtrb::RingBuffer::new(capacity);
        let shared = Arc::new(CaptureShared::default());
        macro_rules! build {
            ($t:ty) => {
                build_stream::<$t>(&device, config, routing, producer, shared.clone())
            };
        }
        let stream = match format {
            SampleFormat::I8 => build!(i8),
            SampleFormat::I16 => build!(i16),
            SampleFormat::I24 => build!(cpal::I24),
            SampleFormat::I32 => build!(i32),
            SampleFormat::U8 => build!(u8),
            SampleFormat::U16 => build!(u16),
            SampleFormat::U24 => build!(cpal::U24),
            SampleFormat::U32 => build!(u32),
            SampleFormat::F32 => build!(f32),
            SampleFormat::F64 => build!(f64),
            other => {
                return Err(format!(
                    "{name} delivers {other} samples, which cannot be recorded."
                ))
            }
        }
        .map_err(|e| describe_open_error(&name, &e))?;
        stream.play().map_err(|e| describe_open_error(&name, &e))?;
        log::info!(
            "Recording from {name} at {sample_rate} Hz ({format}, {} device channels).",
            routing.device_channels
        );
        Ok(Capture {
            stream: Some(stream),
            device_name: name,
            sample_rate,
            channels: spec.channels,
            first_channel: spec.first_channel,
            shared,
            consumer: Some(consumer),
        })
    }

    /// Stop capturing (the device is released; the counters keep their values).
    pub fn stop(&mut self) {
        self.stream = None;
    }

    /// The ring buffer's reading end, for the writer thread.
    pub fn take_consumer(&mut self) -> Option<rtrb::Consumer<f32>> {
        self.consumer.take()
    }

    /// For example "DJM-A9, channels 1-2".
    pub fn input_label(&self) -> String {
        if self.channels == 1 {
            format!("{}, channel {}", self.device_name, self.first_channel)
        } else {
            format!(
                "{}, channels {}-{}",
                self.device_name,
                self.first_channel,
                self.first_channel + 1
            )
        }
    }

    /// Seconds of audio the device has delivered.
    pub fn elapsed_secs(&self) -> f64 {
        self.shared.frames.load(Ordering::Relaxed) as f64 / f64::from(self.sample_rate)
    }

    /// How long the input has been completely silent.
    pub fn silent_secs(&self) -> f64 {
        let frames = self.shared.frames.load(Ordering::Relaxed);
        frames.saturating_sub(self.shared.last_signal.load(Ordering::Relaxed)) as f64
            / f64::from(self.sample_rate)
    }

    /// Seconds of audio the input skipped, which were recorded as silence.
    pub fn skipped_secs(&self) -> f64 {
        self.shared.skipped.load(Ordering::Relaxed) as f64 / f64::from(self.sample_rate)
    }
}

/// Finds audio an input skipped, by comparing when each buffer was captured with
/// when it should have been, given when the one before it was and its length.
///
/// The reference follows the capture times, so the small difference between the
/// interface's clock and the computer's never builds up into a false gap. A late
/// timestamp moves it at once, but an early one only pulls it back gradually, so a
/// timestamp that is merely jittery does not make the next buffer look late.
#[derive(Debug, Clone)]
struct GapDetector {
    rate: f64,
    origin: Option<cpal::StreamInstant>,
    /// When the previous buffer counts as captured (seconds after `origin`), and its frames.
    previous: Option<(f64, usize)>,
}

impl GapDetector {
    fn new(sample_rate: u32) -> GapDetector {
        GapDetector {
            rate: f64::from(sample_rate),
            origin: None,
            previous: None,
        }
    }

    /// The frames missing just before a buffer of `frames` captured at `captured`.
    fn check(&mut self, captured: cpal::StreamInstant, frames: usize) -> u64 {
        let origin = *self.origin.get_or_insert(captured);
        match captured.duration_since(&origin) {
            Some(offset) => self.missing(offset.as_secs_f64(), frames),
            None => {
                // The clock went backwards: start again from here.
                self.origin = Some(captured);
                self.previous = Some((0.0, frames));
                0
            }
        }
    }

    /// As [`GapDetector::check`], with the capture time in seconds.
    fn missing(&mut self, at: f64, frames: usize) -> u64 {
        let Some((then, count)) = self.previous else {
            self.previous = Some((at, frames));
            return 0;
        };
        let buffer = count as f64 / self.rate;
        let expected = then + buffer;
        let extra = at - expected;
        self.previous = Some((at.max(expected - buffer * CATCH_UP), frames));
        if extra >= buffer.max(MIN_GAP_SECONDS) && extra <= MAX_GAP_SECONDS {
            (extra * self.rate).round() as u64
        } else {
            0
        }
    }
}

fn describe_open_error(name: &str, e: &dyn std::fmt::Display) -> String {
    let hint = if cfg!(target_os = "macos") {
        " On macOS, check that Beat Link Trigger (or the terminal that started it) may use the microphone, in System Settings → Privacy & Security → Microphone."
    } else {
        ""
    };
    format!("Unable to record from {name}: {e}.{hint}")
}

/// Which device channels go into the recording.
#[derive(Debug, Clone, Copy)]
struct Routing {
    device_channels: usize,
    first: usize,
    channels: usize,
}

fn build_stream<T>(
    device: &cpal::Device,
    config: StreamConfig,
    routing: Routing,
    mut producer: rtrb::Producer<f32>,
    shared: Arc<CaptureShared>,
) -> Result<cpal::Stream, cpal::BuildStreamError>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let errors = shared.clone();
    let Routing {
        device_channels,
        first,
        channels,
    } = routing;
    let mut gaps = GapDetector::new(config.sample_rate);
    device.build_input_stream::<T, _, _>(
        &config,
        move |data: &[T], info: &cpal::InputCallbackInfo| {
            let frames = data.len() / device_channels;
            let missing = gaps.check(info.timestamp().capture, frames);
            if missing > 0 {
                // Record what the input skipped as silence, in its place.
                match producer.write_chunk_uninit(missing as usize * channels) {
                    Ok(chunk) => {
                        chunk.fill_from_iter(std::iter::repeat(0.0));
                    }
                    Err(_) => {
                        shared.dropped.fetch_add(missing, Ordering::Relaxed);
                    }
                }
                shared.skipped.fetch_add(missing, Ordering::Relaxed);
                shared.gaps.fetch_add(1, Ordering::Relaxed);
                shared.frames.fetch_add(missing, Ordering::Relaxed);
            }
            let mut peaks = [0f32; 2];
            let mut clipped = 0u64;
            let mut heard = false;
            let samples = data
                .chunks_exact(device_channels)
                .flat_map(|frame| frame[first..first + channels].iter())
                .enumerate()
                .map(|(i, s)| {
                    let v: f32 = f32::from_sample_(*s);
                    let level = v.abs();
                    let peak = &mut peaks[i % channels];
                    *peak = peak.max(level);
                    clipped += u64::from(level >= CLIP_LEVEL);
                    heard |= level > SIGNAL_FLOOR;
                    v
                });
            match producer.write_chunk_uninit(frames * channels) {
                Ok(chunk) => {
                    chunk.fill_from_iter(samples);
                }
                Err(_) => {
                    samples.for_each(drop);
                    shared.dropped.fetch_add(frames as u64, Ordering::Relaxed);
                }
            }
            let total = shared.frames.fetch_add(frames as u64, Ordering::Relaxed) + frames as u64;
            if heard {
                shared.last_signal.store(total, Ordering::Relaxed);
            }
            for (slot, peak) in shared.peaks.iter().zip(peaks).take(channels) {
                // Non-negative floats order the same way as their bit patterns.
                slot.fetch_max(peak.to_bits(), Ordering::Relaxed);
            }
            if clipped > 0 {
                shared.clipped.fetch_add(clipped, Ordering::Relaxed);
            }
        },
        move |err: cpal::StreamError| match err {
            cpal::StreamError::BufferUnderrun => {
                errors.xruns.fetch_add(1, Ordering::Relaxed);
            }
            cpal::StreamError::DeviceNotAvailable | cpal::StreamError::StreamInvalidated => {
                log::error!("Audio input stopped: {err}");
                *errors.error.lock() = Some(format!("The audio input stopped: {err}"));
                errors.failed.store(true, Ordering::SeqCst);
            }
            other => log::warn!("Audio input: {other}"),
        },
        Some(Duration::from_secs(5)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feed buffers of `frames` captured at the given times; return the missing frames.
    fn run(rate: u32, buffers: &[(f64, usize)]) -> Vec<u64> {
        let mut gaps = GapDetector::new(rate);
        buffers
            .iter()
            .map(|(at, frames)| gaps.missing(*at, *frames))
            .collect()
    }

    #[test]
    fn steady_buffers_have_no_gaps() {
        let buffers: Vec<(f64, usize)> = (0..1000)
            .map(|i| (i as f64 * 512.0 / 48_000.0, 512))
            .collect();
        assert!(run(48_000, &buffers).iter().all(|m| *m == 0));
    }

    #[test]
    fn jitter_and_clock_drift_are_not_gaps() {
        // A clock 200 ppm slow, with up to 3 ms of jitter on each timestamp: over 10
        // minutes the drift adds up to 120 ms, but never between two buffers.
        let buffers: Vec<(f64, usize)> = (0..50_000)
            .map(|i| {
                let jitter = [0.0, 0.003, -0.002, 0.001][i % 4];
                (i as f64 * 512.0 / 48_000.0 * 1.0002 + jitter, 512)
            })
            .collect();
        assert!(run(48_000, &buffers).iter().all(|m| *m == 0));
    }

    #[test]
    fn measures_gaps_correctly_after_long_clock_drift() {
        // A clock 200 ppm fast: after 10 minutes the timestamps run 120 ms early,
        // but a 230 ms gap is still measured as 230 ms.
        let step = 512.0 / 48_000.0 * 0.9998;
        let mut buffers: Vec<(f64, usize)> = (0..56_250).map(|i| (i as f64 * step, 512)).collect();
        let last = buffers.last().expect("buffers").0;
        buffers.push((last + step + 0.23, 512));
        let missing = run(48_000, &buffers);
        assert!(missing[..56_250].iter().all(|m| *m == 0));
        assert!(
            (missing[56_250] as i64 - 11_040).abs() < 48,
            "{}",
            missing[56_250]
        );
    }

    #[test]
    fn finds_skipped_audio_where_it_happened() {
        // 512-frame buffers at 48 kHz, then 230 ms missing before the fourth.
        let step = 512.0 / 48_000.0;
        let buffers = [
            (0.0, 512),
            (step, 512),
            (2.0 * step, 512),
            (3.0 * step + 0.23, 512),
            (4.0 * step + 0.23, 512),
        ];
        assert_eq!(run(48_000, &buffers), vec![0, 0, 0, 11_040, 0]);
    }

    #[test]
    fn a_gap_must_be_a_whole_buffer() {
        // 30 ms late, but the buffers are 85 ms long: jitter, not a missing buffer.
        let step = 4096.0 / 48_000.0;
        assert_eq!(run(48_000, &[(0.0, 4096), (step + 0.03, 4096)]), vec![0, 0]);
        // A whole buffer late is a gap.
        assert_eq!(
            run(48_000, &[(0.0, 4096), (2.0 * step, 4096)]),
            vec![0, 4096]
        );
    }

    #[test]
    fn ignores_early_buffers_and_huge_jumps() {
        let step = 512.0 / 44_100.0;
        assert_eq!(
            run(44_100, &[(0.0, 512), (step - 0.05, 512), (2.0 * step, 512)]),
            vec![0, 0, 0]
        );
        assert_eq!(run(44_100, &[(0.0, 512), (step + 3600.0, 512)]), vec![0, 0]);
    }
}
