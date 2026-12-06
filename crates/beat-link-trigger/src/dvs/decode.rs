//! Decode an audio file into interleaved stereo `f32` samples.

use std::fs::File;
use std::path::Path;
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

/// Interleaved stereo PCM ready for the mixer.
#[derive(Debug, Clone)]
pub struct Pcm {
    pub sample_rate: u32,
    /// L,R,L,R…
    pub samples: Vec<f32>,
}

impl Pcm {
    pub fn frames(&self) -> usize {
        self.samples.len() / 2
    }

    pub fn duration_ms(&self) -> i64 {
        if self.sample_rate == 0 {
            return 0;
        }
        (self.frames() as i64 * 1000) / i64::from(self.sample_rate)
    }

    /// A stereo tone used when a sample track has no audio file on disk.
    pub fn tone(sample_rate: u32, duration_ms: i64, hz: f32) -> Self {
        let frames = ((i64::from(sample_rate) * duration_ms.max(0)) / 1000) as usize;
        let mut samples = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let t = i as f32 / sample_rate as f32;
            let env = 0.25 + 0.15 * (t * 0.5).sin();
            let s = (t * hz * std::f32::consts::TAU).sin() * env * 0.35;
            samples.push(s);
            samples.push(s * 0.92);
        }
        Pcm {
            sample_rate,
            samples,
        }
    }

    /// Resample to `rate` with linear interpolation (good enough for monitoring).
    pub fn resampled(&self, rate: u32) -> Pcm {
        if rate == 0 || rate == self.sample_rate || self.frames() == 0 {
            return self.clone();
        }
        let out_frames =
            (self.frames() as u64 * u64::from(rate) / u64::from(self.sample_rate)) as usize;
        let mut samples = Vec::with_capacity(out_frames * 2);
        for i in 0..out_frames {
            let src = i as f64 * f64::from(self.sample_rate) / f64::from(rate);
            let i0 = src.floor() as usize;
            let frac = (src - i0 as f64) as f32;
            let i1 = (i0 + 1).min(self.frames().saturating_sub(1));
            for ch in 0..2 {
                let a = self.samples[i0 * 2 + ch];
                let b = self.samples[i1 * 2 + ch];
                samples.push(a + (b - a) * frac);
            }
        }
        Pcm {
            sample_rate: rate,
            samples,
        }
    }
}

/// Decode `path` to stereo `f32` at the file's native rate.
pub fn decode_file(path: &Path) -> Result<Pcm, String> {
    let file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let mut format = symphonia::default::get_probe()
        .probe(
            &hint,
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(|e| format!("probe {}: {e}", path.display()))?;
    let track = format
        .default_track(TrackType::Audio)
        .ok_or_else(|| format!("{} has no audio track", path.display()))?;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|p| p.audio())
        .ok_or_else(|| format!("{} has no audio codec parameters", path.display()))?
        .clone();
    let sample_rate = params.sample_rate.unwrap_or(44_100);
    let id = track.id;
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&params, &AudioDecoderOptions::default())
        .map_err(|e| format!("decoder for {}: {e}", path.display()))?;

    let mut interleaved = Vec::new();
    let mut chunk = Vec::new();
    let mut skipped = 0usize;
    while let Some(packet) = format
        .next_packet()
        .map_err(|e| format!("read {}: {e}", path.display()))?
    {
        if packet.track_id != id {
            continue;
        }
        let buf = match decoder.decode(&packet) {
            Ok(buf) => buf,
            // A malformed packet (a corrupt MP3 frame, say) loses only itself.
            Err(symphonia::core::errors::Error::DecodeError(_)) => {
                skipped += 1;
                continue;
            }
            Err(e) => return Err(format!("decode {}: {e}", path.display())),
        };
        chunk.resize(buf.samples_interleaved(), 0.0);
        buf.copy_to_slice_interleaved(&mut chunk);
        // Interleave by what this buffer holds, not what the codec params claimed.
        push_as_stereo(&mut interleaved, &chunk, buf.num_planes().max(1));
    }
    if skipped > 0 {
        log::debug!(
            "skipped {skipped} undecodable packet(s) in {}",
            path.display()
        );
    }
    if interleaved.is_empty() {
        return Err(format!("{} decoded to no samples", path.display()));
    }
    Ok(Pcm {
        sample_rate,
        samples: interleaved,
    })
}

fn push_as_stereo(out: &mut Vec<f32>, interleaved: &[f32], channels: usize) {
    if channels == 1 {
        for &s in interleaved {
            out.push(s);
            out.push(s);
        }
        return;
    }
    let frames = interleaved.len() / channels;
    out.reserve(frames * 2);
    for i in 0..frames {
        out.push(interleaved[i * channels]);
        out.push(interleaved[i * channels + 1]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tone_duration_matches_request() {
        let pcm = Pcm::tone(48_000, 2_000, 440.0);
        assert_eq!(pcm.sample_rate, 48_000);
        assert_eq!(pcm.frames(), 96_000);
        assert_eq!(pcm.duration_ms(), 2_000);
    }

    #[test]
    fn resample_halves_frame_count() {
        let pcm = Pcm::tone(48_000, 1_000, 220.0);
        let half = pcm.resampled(24_000);
        assert_eq!(half.sample_rate, 24_000);
        assert!((half.frames() as i64 - 24_000).abs() <= 1);
    }
}
