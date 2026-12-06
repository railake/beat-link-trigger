//! Audio file writers for set recordings. WAV and AIFF are written here; FLAC uses
//! the pure-Rust `flacenc` encoder and MP3 uses LAME.
//!
//! Every writer takes interleaved `f32` samples in -1.0..=1.0. WAV and AIFF headers
//! are rewritten every few seconds ([`AudioWriter::checkpoint`]), so a crash or power
//! cut leaves a playable file. FLAC and MP3 files are playable as they are written;
//! their summaries (FLAC's sample count and MD5, MP3's LAME tag) are filled in when
//! the recording finishes.

use super::AudioFormat;
use std::fmt::Display;
use std::fs::File;
use std::io::{self, BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

/// WAV and AIFF store sizes in 32 bits; recordings are split into a new file before
/// the audio data reaches this many bytes.
pub const MAX_PCM_DATA_BYTES: u64 = 4_000_000_000;

pub use super::MP3_BITRATES;

/// How to encode a recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncodeSettings {
    pub format: AudioFormat,
    pub sample_rate: u32,
    pub channels: u16,
    /// Bits per sample for WAV, AIFF and FLAC (16 or 24).
    pub bits: u16,
    /// Bitrate for MP3, in kbit/s.
    pub mp3_kbps: u32,
}

impl EncodeSettings {
    /// For example "WAV, 48 kHz, 24-bit, stereo" or "MP3, 320 kbit/s, 44.1 kHz, mono".
    pub fn describe(&self) -> String {
        let layout = if self.channels == 1 { "mono" } else { "stereo" };
        match self.format {
            AudioFormat::Mp3 => format!(
                "MP3, {} kbit/s, {}, {layout}",
                self.mp3_kbps,
                format_rate(mp3_output_rate(self.sample_rate))
            ),
            format => format!(
                "{}, {}, {}-bit, {layout}",
                format.label(),
                format_rate(self.sample_rate),
                self.bits
            ),
        }
    }
}

/// Format a sample rate as people write it: "48 kHz", "44.1 kHz".
pub fn format_rate(rate: u32) -> String {
    if rate % 1000 == 0 {
        format!("{} kHz", rate / 1000)
    } else {
        format!("{:.1} kHz", f64::from(rate) / 1000.0)
    }
}

/// The MP3 sample rate used for an input rate: MPEG-1 Layer III tops out at 48 kHz,
/// so LAME resamples anything else.
pub fn mp3_output_rate(input: u32) -> u32 {
    match input {
        32_000 | 44_100 | 48_000 => input,
        r if r > 48_000 && r % 44_100 == 0 => 44_100,
        r if r > 48_000 => 48_000,
        _ => 44_100,
    }
}

fn io_error(context: &str, e: impl Display) -> io::Error {
    io::Error::other(format!("{context}: {e}"))
}

/// Convert a sample to a signed integer of `bits` bits.
fn quantize(sample: f32, bits: u16) -> i32 {
    let max = ((1i64 << (bits - 1)) - 1) as f32;
    (sample.clamp(-1.0, 1.0) * max).round() as i32
}

/// A writer for one of the supported formats.
pub enum AudioWriter {
    Pcm(PcmWriter),
    /// Boxed: the FLAC encoder's state is several times the size of the others.
    Flac(Box<FlacWriter>),
    Mp3(Mp3Writer),
}

impl AudioWriter {
    pub fn create(path: &Path, settings: &EncodeSettings) -> io::Result<AudioWriter> {
        if !matches!(settings.channels, 1 | 2) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "recordings are mono or stereo",
            ));
        }
        Ok(match settings.format {
            AudioFormat::Wav => AudioWriter::Pcm(PcmWriter::create(path, false, settings)?),
            AudioFormat::Aiff => AudioWriter::Pcm(PcmWriter::create(path, true, settings)?),
            AudioFormat::Flac => AudioWriter::Flac(Box::new(FlacWriter::create(path, settings)?)),
            AudioFormat::Mp3 => AudioWriter::Mp3(Mp3Writer::create(path, settings)?),
        })
    }

    /// Add interleaved samples (a whole number of frames).
    pub fn write(&mut self, samples: &[f32]) -> io::Result<()> {
        match self {
            AudioWriter::Pcm(w) => w.write(samples),
            AudioWriter::Flac(w) => w.write(samples),
            AudioWriter::Mp3(w) => w.write(samples),
        }
    }

    /// How many more frames fit before the file reaches its format's size limit.
    pub fn room_frames(&self) -> Option<u64> {
        match self {
            AudioWriter::Pcm(w) => Some(w.room_frames()),
            _ => None,
        }
    }

    /// Make the file on disk complete and playable as it stands.
    pub fn checkpoint(&mut self) -> io::Result<()> {
        match self {
            AudioWriter::Pcm(w) => w.checkpoint(false),
            AudioWriter::Flac(w) => w.out.flush(),
            AudioWriter::Mp3(w) => w.out.flush(),
        }
    }

    /// Bytes of audio written so far.
    pub fn bytes_written(&self) -> u64 {
        match self {
            AudioWriter::Pcm(w) => w.data_bytes,
            AudioWriter::Flac(w) => w.bytes,
            AudioWriter::Mp3(w) => w.bytes,
        }
    }

    /// Finish the file, returning its size in bytes.
    pub fn finish(self) -> io::Result<u64> {
        match self {
            AudioWriter::Pcm(w) => w.finish(),
            AudioWriter::Flac(w) => w.finish(),
            AudioWriter::Mp3(w) => w.finish(),
        }
    }
}

fn finish_file(out: BufWriter<File>) -> io::Result<u64> {
    let file = out.into_inner().map_err(|e| e.into_error())?;
    file.sync_all()?;
    Ok(file.metadata()?.len())
}

// ---------------------------------------------------------------------- WAV and AIFF

/// The 80-bit IEEE 754 extended float AIFF uses for the sample rate.
pub fn ieee_extended(value: u32) -> [u8; 10] {
    let mut out = [0u8; 10];
    if value == 0 {
        return out;
    }
    let msb = 31 - value.leading_zeros();
    let exponent = 16383 + msb as u16;
    let mantissa = u64::from(value) << (63 - msb);
    out[..2].copy_from_slice(&exponent.to_be_bytes());
    out[2..].copy_from_slice(&mantissa.to_be_bytes());
    out
}

/// Writes uncompressed PCM as WAV (little-endian) or AIFF (big-endian).
pub struct PcmWriter {
    out: BufWriter<File>,
    aiff: bool,
    channels: u16,
    bits: u16,
    sample_rate: u32,
    data_bytes: u64,
    scratch: Vec<u8>,
}

impl PcmWriter {
    fn create(path: &Path, aiff: bool, settings: &EncodeSettings) -> io::Result<PcmWriter> {
        if !matches!(settings.bits, 16 | 24) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "WAV and AIFF recordings are 16 or 24 bit",
            ));
        }
        let mut w = PcmWriter {
            out: BufWriter::with_capacity(1 << 20, File::create(path)?),
            aiff,
            channels: settings.channels,
            bits: settings.bits,
            sample_rate: settings.sample_rate,
            data_bytes: 0,
            scratch: Vec::new(),
        };
        let header = w.header(0);
        w.out.write_all(&header)?;
        Ok(w)
    }

    fn frame_bytes(&self) -> u64 {
        u64::from(self.channels) * u64::from(self.bits / 8)
    }

    /// The file header for the data written so far (`pad` is the padding byte that
    /// follows odd-length data once the file is finished).
    fn header(&self, pad: u32) -> Vec<u8> {
        let data = self.data_bytes as u32;
        let block = self.frame_bytes() as u16;
        let mut h = Vec::with_capacity(54);
        if self.aiff {
            h.extend_from_slice(b"FORM");
            h.extend_from_slice(&(46 + data + pad).to_be_bytes());
            h.extend_from_slice(b"AIFFCOMM");
            h.extend_from_slice(&18u32.to_be_bytes());
            h.extend_from_slice(&self.channels.to_be_bytes());
            h.extend_from_slice(&(self.data_bytes / self.frame_bytes()).to_be_bytes()[4..]);
            h.extend_from_slice(&self.bits.to_be_bytes());
            h.extend_from_slice(&ieee_extended(self.sample_rate));
            h.extend_from_slice(b"SSND");
            h.extend_from_slice(&(8 + data).to_be_bytes());
            h.extend_from_slice(&[0; 8]); // offset and block size
        } else {
            // Plain PCM (format 1) even for 24-bit: CDJs and older software do not
            // all read WAVE_FORMAT_EXTENSIBLE files.
            h.extend_from_slice(b"RIFF");
            h.extend_from_slice(&(36 + data + pad).to_le_bytes());
            h.extend_from_slice(b"WAVEfmt ");
            h.extend_from_slice(&16u32.to_le_bytes());
            h.extend_from_slice(&1u16.to_le_bytes());
            h.extend_from_slice(&self.channels.to_le_bytes());
            h.extend_from_slice(&self.sample_rate.to_le_bytes());
            h.extend_from_slice(&(self.sample_rate * u32::from(block)).to_le_bytes());
            h.extend_from_slice(&block.to_le_bytes());
            h.extend_from_slice(&self.bits.to_le_bytes());
            h.extend_from_slice(b"data");
            h.extend_from_slice(&data.to_le_bytes());
        }
        h
    }

    fn room_frames(&self) -> u64 {
        MAX_PCM_DATA_BYTES.saturating_sub(self.data_bytes) / self.frame_bytes()
    }

    fn write(&mut self, samples: &[f32]) -> io::Result<()> {
        self.scratch.clear();
        for &s in samples {
            let v = quantize(s, self.bits);
            match (self.aiff, self.bits) {
                (false, 16) => self.scratch.extend_from_slice(&(v as i16).to_le_bytes()),
                (false, _) => self.scratch.extend_from_slice(&v.to_le_bytes()[..3]),
                (true, 16) => self.scratch.extend_from_slice(&(v as i16).to_be_bytes()),
                (true, _) => self.scratch.extend_from_slice(&v.to_be_bytes()[1..]),
            }
        }
        self.out.write_all(&self.scratch)?;
        self.data_bytes += self.scratch.len() as u64;
        Ok(())
    }

    fn checkpoint(&mut self, finished: bool) -> io::Result<()> {
        let pad = u32::from(finished && self.data_bytes % 2 == 1);
        let header = self.header(pad);
        self.out.seek(SeekFrom::Start(0))?;
        self.out.write_all(&header)?;
        self.out.seek(SeekFrom::End(0))?;
        self.out.flush()
    }

    fn finish(mut self) -> io::Result<u64> {
        if self.data_bytes % 2 == 1 {
            self.out.write_all(&[0])?;
        }
        self.checkpoint(true)?;
        finish_file(self.out)
    }
}

// ---------------------------------------------------------------------- FLAC

const FLAC_BLOCK_SIZE: usize = 4096;

/// The bytes of a FLAC stream header or frame.
fn flac_bytes<T: flacenc::component::BitRepr>(part: &T) -> io::Result<Vec<u8>> {
    let mut sink = flacenc::bitsink::MemSink::<u8>::with_capacity(part.count_bits());
    part.write(&mut sink)
        .map_err(|e| io_error("FLAC encoder", e))?;
    Ok(sink.into_inner())
}

/// Writes FLAC a block at a time with `flacenc`.
pub struct FlacWriter {
    out: BufWriter<File>,
    config: flacenc::error::Verified<flacenc::config::Encoder>,
    stream: flacenc::component::Stream,
    framebuf: flacenc::source::FrameBuf,
    context: flacenc::source::Context,
    pending: Vec<i32>,
    channels: usize,
    bits: u16,
    bytes: u64,
    frame_sizes: Option<(usize, usize)>,
}

impl FlacWriter {
    fn create(path: &Path, settings: &EncodeSettings) -> io::Result<FlacWriter> {
        use flacenc::error::Verify;
        if !matches!(settings.bits, 16 | 24) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "FLAC recordings are 16 or 24 bit",
            ));
        }
        let channels = usize::from(settings.channels);
        let bits = usize::from(settings.bits);
        let mut config = flacenc::config::Encoder::default();
        config.block_size = FLAC_BLOCK_SIZE;
        let config = config
            .into_verified()
            .map_err(|(_, e)| io_error("FLAC encoder settings", e))?;
        let mut stream =
            flacenc::component::Stream::new(settings.sample_rate as usize, channels, bits)
                .map_err(|e| io_error("FLAC stream", e))?;
        // Placeholders until the recording finishes (zero frame sizes mean "unknown").
        let info = stream.stream_info_mut();
        info.set_block_sizes(FLAC_BLOCK_SIZE, FLAC_BLOCK_SIZE)
            .map_err(|e| io_error("FLAC stream", e))?;
        info.set_frame_sizes(0, 0)
            .map_err(|e| io_error("FLAC stream", e))?;
        let mut out = BufWriter::with_capacity(1 << 20, File::create(path)?);
        let header = flac_bytes(&stream)?;
        out.write_all(&header)?;
        Ok(FlacWriter {
            out,
            config,
            stream,
            framebuf: flacenc::source::FrameBuf::with_size(channels, FLAC_BLOCK_SIZE)
                .map_err(|e| io_error("FLAC buffer", e))?,
            context: flacenc::source::Context::new(bits, channels),
            pending: Vec::with_capacity(FLAC_BLOCK_SIZE * channels),
            channels,
            bits: settings.bits,
            bytes: header.len() as u64,
            frame_sizes: None,
        })
    }

    fn write(&mut self, samples: &[f32]) -> io::Result<()> {
        let block = FLAC_BLOCK_SIZE * self.channels;
        for &s in samples {
            self.pending.push(quantize(s, self.bits));
            if self.pending.len() == block {
                let full = std::mem::take(&mut self.pending);
                self.encode_block(&full)?;
                self.pending = full;
                self.pending.clear();
            }
        }
        Ok(())
    }

    fn encode_block(&mut self, samples: &[i32]) -> io::Result<()> {
        use flacenc::source::Fill;
        self.framebuf
            .fill_interleaved(samples)
            .map_err(|e| io_error("FLAC encoder", e))?;
        self.context
            .fill_interleaved(samples)
            .map_err(|e| io_error("FLAC encoder", e))?;
        let number = self.context.current_frame_number().unwrap_or(0);
        let frame = flacenc::encode_fixed_size_frame(
            &self.config,
            &self.framebuf,
            number,
            self.stream.stream_info(),
        )
        .map_err(|e| io_error("FLAC encoder", e))?;
        let bytes = flac_bytes(&frame)?;
        self.out.write_all(&bytes)?;
        self.bytes += bytes.len() as u64;
        let (lo, hi) = self.frame_sizes.unwrap_or((usize::MAX, 0));
        self.frame_sizes = Some((lo.min(bytes.len()), hi.max(bytes.len())));
        Ok(())
    }

    fn finish(mut self) -> io::Result<u64> {
        if !self.pending.is_empty() {
            let rest = std::mem::take(&mut self.pending);
            self.encode_block(&rest)?;
        }
        let info = self.stream.stream_info_mut();
        info.set_md5_digest(&self.context.md5_digest());
        info.set_total_samples(self.context.total_samples());
        if let Some((lo, hi)) = self.frame_sizes {
            info.set_frame_sizes(lo, hi)
                .map_err(|e| io_error("FLAC stream", e))?;
        }
        let header = flac_bytes(&self.stream)?;
        self.out.seek(SeekFrom::Start(0))?;
        self.out.write_all(&header)?;
        self.out.seek(SeekFrom::End(0))?;
        finish_file(self.out)
    }
}

// ---------------------------------------------------------------------- MP3

/// MP3 frames handed to LAME per call.
const MP3_CHUNK_FRAMES: usize = 4096;

/// Writes constant-bitrate MP3 with LAME.
pub struct Mp3Writer {
    out: BufWriter<File>,
    encoder: mp3lame_encoder::Encoder,
    channels: usize,
    buffer: Vec<u8>,
    bytes: u64,
}

fn mp3_bitrate(kbps: u32) -> mp3lame_encoder::Bitrate {
    use mp3lame_encoder::Bitrate::*;
    match kbps {
        0..=128 => Kbps128,
        129..=160 => Kbps160,
        161..=192 => Kbps192,
        193..=224 => Kbps224,
        225..=256 => Kbps256,
        _ => Kbps320,
    }
}

impl Mp3Writer {
    fn create(path: &Path, settings: &EncodeSettings) -> io::Result<Mp3Writer> {
        use mp3lame_encoder::{Builder, Mode, Quality, VbrMode};
        let e = |e: mp3lame_encoder::BuildError| io_error("MP3 encoder", e);
        let mut b =
            Builder::new().ok_or_else(|| io::Error::other("Unable to start the MP3 encoder"))?;
        b.set_num_channels(settings.channels as u8).map_err(e)?;
        b.set_sample_rate(settings.sample_rate).map_err(e)?;
        b.set_output_sample_rate(std::num::NonZeroU32::new(mp3_output_rate(
            settings.sample_rate,
        )))
        .map_err(e)?;
        b.set_vbr_mode(VbrMode::Off).map_err(e)?;
        b.set_brate(mp3_bitrate(settings.mp3_kbps)).map_err(e)?;
        b.set_quality(Quality::NearBest).map_err(e)?;
        b.set_mode(if settings.channels == 1 {
            Mode::Mono
        } else {
            Mode::JointStereo
        })
        .map_err(e)?;
        // Reserves the first frame for the LAME tag (exact length, gapless playback),
        // filled in by `finish`.
        b.set_to_write_vbr_tag(true).map_err(e)?;
        Ok(Mp3Writer {
            out: BufWriter::with_capacity(1 << 18, File::create(path)?),
            encoder: b.build().map_err(e)?,
            channels: usize::from(settings.channels),
            buffer: Vec::new(),
            bytes: 0,
        })
    }

    fn write(&mut self, samples: &[f32]) -> io::Result<()> {
        use mp3lame_encoder::{InterleavedPcm, MonoPcm};
        for chunk in samples.chunks(MP3_CHUNK_FRAMES * self.channels) {
            self.buffer.clear();
            self.buffer
                .reserve(mp3lame_encoder::max_required_buffer_size(
                    chunk.len() / self.channels,
                ));
            let result = if self.channels == 2 {
                self.encoder
                    .encode_to_vec(InterleavedPcm(chunk), &mut self.buffer)
            } else {
                self.encoder.encode_to_vec(MonoPcm(chunk), &mut self.buffer)
            };
            result.map_err(|e| io_error("MP3 encoder", e))?;
            self.out.write_all(&self.buffer)?;
            self.bytes += self.buffer.len() as u64;
        }
        Ok(())
    }

    fn finish(mut self) -> io::Result<u64> {
        self.buffer.clear();
        self.buffer
            .reserve(mp3lame_encoder::max_required_buffer_size(0));
        self.encoder
            .flush_to_vec::<mp3lame_encoder::FlushNoGap>(&mut self.buffer)
            .map_err(|e| io_error("MP3 encoder", e))?;
        self.out.write_all(&self.buffer)?;
        let tag_size = self.encoder.lame_tag_size();
        if tag_size > 0 {
            let mut tag = Vec::with_capacity(tag_size);
            if self.encoder.lame_tag_encode_to_vec(&mut tag).is_some() {
                self.out.seek(SeekFrom::Start(0))?;
                self.out.write_all(&tag)?;
                self.out.seek(SeekFrom::End(0))?;
            }
        }
        finish_file(self.out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use symphonia::core::codecs::audio::AudioDecoderOptions;
    use symphonia::core::formats::probe::Hint;
    use symphonia::core::formats::{FormatOptions, TrackType};
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;

    /// A 1 kHz tone at half scale, different in each channel so swaps would show.
    fn tone(rate: u32, channels: u16, seconds: f32) -> Vec<f32> {
        let frames = (rate as f32 * seconds) as usize;
        let mut v = Vec::with_capacity(frames * channels as usize);
        for i in 0..frames {
            let s = (i as f32 * 1000.0 * std::f32::consts::TAU / rate as f32).sin() * 0.5;
            v.push(s);
            if channels == 2 {
                v.push(-s * 0.5);
            }
        }
        v
    }

    struct Decoded {
        rate: u32,
        channels: usize,
        samples: Vec<f32>,
    }

    fn decode(path: &Path) -> Decoded {
        let mss = MediaSourceStream::new(Box::new(File::open(path).unwrap()), Default::default());
        let mut format = symphonia::default::get_probe()
            .probe(
                &Hint::new(),
                mss,
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            .unwrap();
        let track = format.default_track(TrackType::Audio).unwrap();
        let params = track
            .codec_params
            .as_ref()
            .unwrap()
            .audio()
            .unwrap()
            .clone();
        let id = track.id;
        let mut decoder = symphonia::default::get_codecs()
            .make_audio_decoder(&params, &AudioDecoderOptions::default())
            .unwrap();
        let mut samples = Vec::new();
        let mut chunk: Vec<f32> = Vec::new();
        while let Some(packet) = format.next_packet().unwrap() {
            if packet.track_id != id {
                continue;
            }
            let buf = decoder.decode(&packet).unwrap();
            chunk.resize(buf.samples_interleaved(), 0.0);
            buf.copy_to_slice_interleaved(&mut chunk);
            samples.extend_from_slice(&chunk);
        }
        Decoded {
            rate: params.sample_rate.unwrap(),
            channels: params.channels.unwrap().count(),
            samples,
        }
    }

    fn record(
        dir: &Path,
        settings: EncodeSettings,
        input: &[f32],
        name: &str,
    ) -> (std::path::PathBuf, u64) {
        let path = dir.join(name);
        let mut w = AudioWriter::create(&path, &settings).unwrap();
        // Uneven writes, as the audio callback delivers them.
        for chunk in input.chunks(1234 * settings.channels as usize) {
            w.write(chunk).unwrap();
        }
        w.checkpoint().unwrap();
        let size = w.finish().unwrap();
        assert_eq!(size, std::fs::metadata(&path).unwrap().len());
        (path, size)
    }

    fn settings(format: AudioFormat, rate: u32, channels: u16, bits: u16) -> EncodeSettings {
        EncodeSettings {
            format,
            sample_rate: rate,
            channels,
            bits,
            mp3_kbps: 320,
        }
    }

    #[test]
    fn lossless_formats_round_trip_exactly() {
        let dir = tempfile::tempdir().unwrap();
        for format in [AudioFormat::Wav, AudioFormat::Aiff, AudioFormat::Flac] {
            for (channels, bits) in [(2, 24), (2, 16), (1, 24), (1, 16)] {
                let s = settings(format, 48_000, channels, bits);
                let input = tone(48_000, channels, 0.3);
                let name = format!("{bits}-{channels}.{}", format.extension());
                let (path, _) = record(dir.path(), s, &input, &name);
                let d = decode(&path);
                assert_eq!((d.rate, d.channels), (48_000, channels as usize), "{name}");
                assert_eq!(
                    d.samples.len(),
                    input.len(),
                    "{format:?} {name}: every frame comes back"
                );
                let tolerance = 1.5 / (1u32 << (bits - 1)) as f32;
                for (i, (a, b)) in input.iter().zip(&d.samples).enumerate() {
                    assert!(
                        (a - b).abs() <= tolerance,
                        "{format:?} {name} sample {i}: {a} vs {b}"
                    );
                }
            }
        }
    }

    #[test]
    fn mp3_keeps_length_and_signal() {
        let dir = tempfile::tempdir().unwrap();
        for (rate, channels) in [(48_000, 2), (44_100, 1), (96_000, 2)] {
            let s = settings(AudioFormat::Mp3, rate, channels, 24);
            let input = tone(rate, channels, 2.0);
            let (path, size) = record(dir.path(), s, &input, &format!("{rate}-{channels}.mp3"));
            // 320 kbit/s for two seconds, give or take the encoder's framing.
            assert!((70_000..=90_000).contains(&size), "{size} bytes");
            let d = decode(&path);
            assert_eq!(
                (d.rate, d.channels),
                (mp3_output_rate(rate), channels as usize)
            );
            let frames = d.samples.len() / d.channels;
            let expected = 2 * mp3_output_rate(rate) as usize;
            // The LAME tag lets decoders trim the encoder delay and padding.
            assert!(
                frames.abs_diff(expected) < 2400,
                "{frames} frames decoded, expected about {expected}"
            );
            let rms = (d
                .samples
                .iter()
                .step_by(d.channels)
                .map(|s| s * s)
                .sum::<f32>()
                / frames as f32)
                .sqrt();
            assert!(
                (rms - 0.5 / 2f32.sqrt()).abs() < 0.02,
                "left channel RMS {rms}"
            );
        }
    }

    #[test]
    fn wav_and_aiff_headers_match_the_specs() {
        assert_eq!(
            ieee_extended(44_100),
            [0x40, 0x0E, 0xAC, 0x44, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(
            ieee_extended(48_000),
            [0x40, 0x0E, 0xBB, 0x80, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(
            ieee_extended(96_000),
            [0x40, 0x0F, 0xBB, 0x80, 0, 0, 0, 0, 0, 0]
        );
        let dir = tempfile::tempdir().unwrap();
        // Odd-length AIFF data (mono 24-bit, 3 frames) is padded to an even length.
        let (path, size) = record(
            dir.path(),
            settings(AudioFormat::Aiff, 44_100, 1, 24),
            &[0.5, -0.5, 0.25],
            "odd.aif",
        );
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(size, 54 + 9 + 1);
        assert_eq!(&bytes[4..8], &(46u32 + 9 + 1).to_be_bytes());
        assert_eq!(&bytes[22..26], &3u32.to_be_bytes(), "frame count");
        assert_eq!(
            &bytes[42..46],
            &(8u32 + 9).to_be_bytes(),
            "SSND size excludes the pad byte"
        );
        let (path, _) = record(
            dir.path(),
            settings(AudioFormat::Wav, 48_000, 2, 24),
            &[0.0; 8],
            "short.wav",
        );
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(bytes.len(), 44 + 24);
        assert_eq!(&bytes[20..22], &1u16.to_le_bytes(), "plain PCM format tag");
        assert_eq!(&bytes[40..44], &24u32.to_le_bytes());
    }

    #[test]
    fn checkpoints_leave_a_playable_wav_mid_recording() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("live.wav");
        let mut w = AudioWriter::create(&path, &settings(AudioFormat::Wav, 48_000, 2, 16)).unwrap();
        w.write(&tone(48_000, 2, 0.5)).unwrap();
        w.checkpoint().unwrap();
        // Read while still open, as after a crash.
        assert_eq!(decode(&path).samples.len(), 48_000);
        assert_eq!(w.room_frames(), Some((MAX_PCM_DATA_BYTES - 96_000) / 4));
        w.finish().unwrap();
    }

    #[test]
    fn empty_recordings_are_still_valid_files() {
        let dir = tempfile::tempdir().unwrap();
        for format in [
            AudioFormat::Wav,
            AudioFormat::Aiff,
            AudioFormat::Flac,
            AudioFormat::Mp3,
        ] {
            let path = dir.path().join(format!("empty.{}", format.extension()));
            let w = AudioWriter::create(&path, &settings(format, 48_000, 2, 24)).unwrap();
            w.finish().unwrap();
            match format {
                AudioFormat::Wav | AudioFormat::Aiff => {
                    assert!(decode(&path).samples.is_empty(), "{format:?}")
                }
                // A frameless FLAC is valid but few players open it; sessions delete
                // recordings that received no audio.
                AudioFormat::Flac => assert_eq!(&std::fs::read(&path).unwrap()[..4], b"fLaC"),
                AudioFormat::Mp3 => {}
            }
        }
    }

    #[test]
    fn descriptions_read_naturally() {
        assert_eq!(
            settings(AudioFormat::Flac, 44_100, 2, 24).describe(),
            "FLAC, 44.1 kHz, 24-bit, stereo"
        );
        assert_eq!(
            settings(AudioFormat::Mp3, 96_000, 1, 24).describe(),
            "MP3, 320 kbit/s, 48 kHz, mono"
        );
        assert_eq!(mp3_output_rate(88_200), 44_100);
    }
}
