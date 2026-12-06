//! Multi-deck software playback: the computer plays the audio in DVS / Performance
//! mode, so needle search moves this playhead (and HID reports follow it).

use super::decode::Pcm;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, StreamConfig};
use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

/// Interleaved samples the mix buffer holds before any callback runs (far
/// more than an output buffer asks for at once).
const MIX_CAPACITY: usize = 16_384;

/// Shared state one deck reads from the audio callback.
#[derive(Debug)]
struct DeckVoice {
    pcm: Arc<Pcm>,
    /// Fractional frame position inside `pcm`.
    position: f64,
    playing: bool,
    /// Playback speed, 1.0 at normal pitch.
    speed: f64,
}

impl DeckVoice {
    fn position_ms(&self) -> i64 {
        if self.pcm.sample_rate == 0 {
            return 0;
        }
        (self.position * 1000.0 / f64::from(self.pcm.sample_rate)) as i64
    }
}

/// What the GUI and HID layer see for one deck.
#[derive(Debug, Clone)]
pub struct DeckSnapshot {
    pub loaded: bool,
    pub playing: bool,
    pub position_ms: i64,
    pub length_ms: i64,
    pub speed: f64,
}

/// Mixes up to four decks onto the default output device.
pub struct Engine {
    decks: Mutex<BTreeMap<u8, DeckVoice>>,
    sample_rate: AtomicU64,
    running: AtomicBool,
    /// Held so the stream stays open.
    _stream: Mutex<Option<cpal::Stream>>,
}

impl Engine {
    pub fn new() -> Arc<Self> {
        Arc::new(Engine {
            decks: Mutex::new(BTreeMap::new()),
            sample_rate: AtomicU64::new(48_000),
            running: AtomicBool::new(false),
            _stream: Mutex::new(None),
        })
    }

    /// Open the default output and start mixing. Idempotent.
    pub fn start(self: &Arc<Self>) -> Result<(), String> {
        if self.running.load(Ordering::SeqCst) {
            return Ok(());
        }
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| "no default audio output".to_string())?;
        let supported = device
            .default_output_config()
            .map_err(|e| format!("output config: {e}"))?;
        let sample_rate = supported.sample_rate();
        self.sample_rate
            .store(u64::from(sample_rate), Ordering::SeqCst);
        let config = StreamConfig {
            channels: 2,
            sample_rate,
            buffer_size: cpal::BufferSize::Default,
        };
        let engine = Arc::clone(self);
        let stream = match supported.sample_format() {
            SampleFormat::F32 => build_stream::<f32>(&device, &config, engine)?,
            SampleFormat::I16 => build_stream::<i16>(&device, &config, engine)?,
            SampleFormat::U16 => build_stream::<u16>(&device, &config, engine)?,
            other => return Err(format!("unsupported output format {other}")),
        };
        stream.play().map_err(|e| format!("start output: {e}"))?;
        *self._stream.lock() = Some(stream);
        self.running.store(true, Ordering::SeqCst);
        Ok(())
    }

    pub fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
        *self._stream.lock() = None;
        self.decks.lock().clear();
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    /// Replace a deck's audio. Resamples to the output rate when needed.
    pub fn load(&self, deck: u8, pcm: Pcm) {
        let rate = self.sample_rate.load(Ordering::SeqCst) as u32;
        let pcm = if pcm.sample_rate == rate {
            pcm
        } else {
            pcm.resampled(rate)
        };
        // Bind the old voice so its (possibly huge) PCM is freed after the
        // lock is released, not while the audio callback waits on it.
        let old = self.decks.lock().insert(
            deck,
            DeckVoice {
                pcm: Arc::new(pcm),
                position: 0.0,
                playing: false,
                speed: 1.0,
            },
        );
        drop(old);
    }

    pub fn unload(&self, deck: u8) {
        let old = self.decks.lock().remove(&deck);
        drop(old);
    }

    pub fn set_playing(&self, deck: u8, playing: bool) {
        if let Some(v) = self.decks.lock().get_mut(&deck) {
            v.playing = playing;
        }
    }

    pub fn seek_ms(&self, deck: u8, ms: i64) {
        if let Some(v) = self.decks.lock().get_mut(&deck) {
            let rate = f64::from(v.pcm.sample_rate);
            let max = v.pcm.frames().saturating_sub(1) as f64;
            v.position = ((ms.max(0) as f64) * rate / 1000.0).clamp(0.0, max);
        }
    }

    pub fn set_speed(&self, deck: u8, speed: f64) {
        if let Some(v) = self.decks.lock().get_mut(&deck) {
            v.speed = if speed.is_finite() && speed > 0.05 {
                speed
            } else {
                1.0
            };
        }
    }

    pub fn snapshot(&self, deck: u8) -> DeckSnapshot {
        match self.decks.lock().get(&deck) {
            Some(v) => DeckSnapshot {
                loaded: true,
                playing: v.playing,
                position_ms: v.position_ms(),
                length_ms: v.pcm.duration_ms(),
                speed: v.speed,
            },
            None => DeckSnapshot {
                loaded: false,
                playing: false,
                position_ms: 0,
                length_ms: 0,
                speed: 1.0,
            },
        }
    }

    pub fn decks(&self) -> Vec<u8> {
        self.decks.lock().keys().copied().collect()
    }

    /// Mix the next `frames` of stereo output into `out` (interleaved).
    fn render(&self, out: &mut [f32]) {
        for s in out.iter_mut() {
            *s = 0.0;
        }
        let frames = out.len() / 2;
        let mut decks = self.decks.lock();
        for voice in decks.values_mut() {
            if !voice.playing || voice.pcm.frames() < 2 {
                continue;
            }
            let pcm = &voice.pcm.samples;
            let max = (voice.pcm.frames() - 1) as f64;
            for i in 0..frames {
                if voice.position >= max {
                    voice.playing = false;
                    voice.position = max;
                    break;
                }
                let i0 = voice.position.floor() as usize;
                let frac = (voice.position - i0 as f64) as f32;
                let i1 = (i0 + 1).min(voice.pcm.frames() - 1);
                for ch in 0..2 {
                    let a = pcm[i0 * 2 + ch];
                    let b = pcm[i1 * 2 + ch];
                    out[i * 2 + ch] += a + (b - a) * frac;
                }
                voice.position = (voice.position + voice.speed).min(max);
            }
        }
        // Soft clip so stacked decks don't hard-distort.
        for s in out.iter_mut() {
            *s = s.tanh();
        }
    }
}

fn build_stream<T>(
    device: &cpal::Device,
    config: &StreamConfig,
    engine: Arc<Engine>,
) -> Result<cpal::Stream, String>
where
    T: cpal::SizedSample + cpal::FromSample<f32>,
{
    let err_fn = |e| log::error!("DVS audio output error: {e}");
    // Allocated here, not in the realtime callback; it only grows if a
    // callback ever asks for more than this.
    let mut mix: Vec<f32> = Vec::with_capacity(MIX_CAPACITY);
    device
        .build_output_stream(
            config,
            move |data: &mut [T], _| {
                mix.resize(data.len(), 0.0);
                engine.render(&mut mix);
                for (i, sample) in data.iter_mut().enumerate() {
                    *sample = T::from_sample(mix[i]);
                }
            },
            err_fn,
            None,
        )
        .map_err(|e| format!("build output stream: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seek_and_render_advance_playhead() {
        let engine = Engine::new();
        engine.load(1, Pcm::tone(48_000, 5_000, 440.0));
        engine.seek_ms(1, 1_000);
        let before = engine.snapshot(1).position_ms;
        assert!((before - 1_000).abs() < 5);
        engine.set_playing(1, true);
        let mut out = vec![0.0f32; 48_000 * 2]; // 1 s
        engine.render(&mut out);
        let after = engine.snapshot(1).position_ms;
        assert!((after - 2_000).abs() < 20, "before={before} after={after}");
        assert!(out.iter().any(|s| s.abs() > 0.01));
    }

    #[test]
    fn end_of_track_stops_playback() {
        let engine = Engine::new();
        engine.load(2, Pcm::tone(48_000, 100, 330.0));
        engine.set_playing(2, true);
        let mut out = vec![0.0f32; 48_000]; // 0.5 s stereo → longer than track
        engine.render(&mut out);
        assert!(!engine.snapshot(2).playing);
    }
}
