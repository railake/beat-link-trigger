//! Audio input for DVS, using the system's audio devices through cpal.

use std::sync::mpsc;
use std::thread;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use crossbeam_channel::Sender;

/// An input device that can supply a stereo pair.
#[derive(Debug, Clone, PartialEq)]
pub struct InputDevice {
    pub name: String,
    pub channels: u16,
    pub sample_rate: u32,
}

/// List the input devices with at least two channels.
pub fn input_devices() -> Vec<InputDevice> {
    let host = cpal::default_host();
    let Ok(devices) = host.input_devices() else { return Vec::new() };
    devices
        .filter_map(|d| {
            let name = d.name().ok()?;
            let config = d.default_input_config().ok()?;
            (config.channels() >= 2).then(|| InputDevice {
                name,
                channels: config.channels(),
                sample_rate: config.sample_rate().0,
            })
        })
        .collect()
}

/// A block of interleaved stereo samples from the selected channel pair.
pub struct Block {
    pub frames: Vec<f32>,
    pub sample_rate: f64,
}

/// A running input stream. Dropping it stops the audio.
pub struct InputStream {
    stop: Option<mpsc::Sender<()>>,
    thread: Option<thread::JoinHandle<()>>,
    pub device: InputDevice,
}

impl Drop for InputStream {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Start capturing `device` (or the default input), sending the channel pair that
/// starts at `left_channel` to `blocks`. The stream lives on its own thread because
/// some platforms' streams can't move between threads.
pub fn start(device: Option<&str>, left_channel: u16, blocks: Sender<Block>, errors: Sender<String>) -> Result<InputStream, String> {
    let (ready_tx, ready_rx) = mpsc::channel::<Result<InputDevice, String>>();
    let (stop_tx, stop_rx) = mpsc::channel::<()>();
    let wanted = device.map(str::to_string);
    let thread = thread::Builder::new()
        .name("DVS audio input".into())
        .spawn(move || {
            let stream = match open(wanted.as_deref(), left_channel, blocks, errors) {
                Ok((stream, info)) => {
                    let _ = ready_tx.send(Ok(info));
                    stream
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                    return;
                }
            };
            // Wait until the owner drops its sender, then let the stream go.
            let _ = stop_rx.recv();
            drop(stream);
        })
        .map_err(|e| format!("Unable to start the audio thread: {e}"))?;
    match ready_rx.recv() {
        Ok(Ok(device)) => Ok(InputStream {
            stop: Some(stop_tx),
            thread: Some(thread),
            device,
        }),
        Ok(Err(e)) => {
            let _ = thread.join();
            Err(e)
        }
        Err(_) => Err("The audio thread stopped unexpectedly.".into()),
    }
}

fn open(wanted: Option<&str>, left_channel: u16, blocks: Sender<Block>, errors: Sender<String>) -> Result<(cpal::Stream, InputDevice), String> {
    let host = cpal::default_host();
    let device = match wanted {
        Some(name) => host
            .input_devices()
            .map_err(|e| e.to_string())?
            .find(|d| d.name().map(|n| n == name).unwrap_or(false))
            .ok_or_else(|| format!("The audio input \"{name}\" is not connected."))?,
        None => host.default_input_device().ok_or_else(|| "There is no audio input device.".to_string())?,
    };
    let name = device.name().unwrap_or_else(|_| "Unknown device".into());
    let supported = device.default_input_config().map_err(|e| format!("{name}: {e}"))?;
    let channels = supported.channels();
    if u32::from(left_channel) + 1 >= u32::from(channels) {
        return Err(format!(
            "{name} has {channels} input channels, so it has no channels {} and {}.",
            u32::from(left_channel) + 1,
            u32::from(left_channel) + 2
        ));
    }
    let sample_rate = supported.sample_rate().0;
    let config = supported.config();
    let info = InputDevice {
        name: name.clone(),
        channels,
        sample_rate,
    };
    let pick = Picker {
        channels: usize::from(channels),
        left: usize::from(left_channel),
        sample_rate: f64::from(sample_rate),
        blocks,
    };
    let err = move |e: cpal::StreamError| {
        let _ = errors.try_send(e.to_string());
    };
    let stream = match supported.sample_format() {
        SampleFormat::F32 => build::<f32>(&device, config, pick, err),
        SampleFormat::I16 => build::<i16>(&device, config, pick, err),
        SampleFormat::I32 => build::<i32>(&device, config, pick, err),
        SampleFormat::U16 => build::<u16>(&device, config, pick, err),
        other => return Err(format!("{name} uses the unsupported sample format {other}.")),
    }
    .map_err(|e| format!("{name}: {e}"))?;
    stream.play().map_err(|e| format!("{name}: {e}"))?;
    Ok((stream, info))
}

struct Picker {
    channels: usize,
    left: usize,
    sample_rate: f64,
    blocks: Sender<Block>,
}

fn build<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    pick: Picker,
    err: impl FnMut(cpal::StreamError) + Send + 'static,
) -> Result<cpal::Stream, cpal::BuildStreamError>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    device.build_input_stream::<T, _, _>(
        &config,
        move |data: &[T], _| {
            // One allocation per callback, sized up front; the block is handed off
            // to the decoder thread, which owns it from then on.
            let mut frames = Vec::with_capacity(data.len() / pick.channels * 2);
            for f in data.chunks_exact(pick.channels) {
                frames.push(f[pick.left].to_sample::<f32>());
                frames.push(f[pick.left + 1].to_sample::<f32>());
            }
            // Never block the audio thread; if the decoder falls behind, drop audio.
            let _ = pick.blocks.try_send(Block {
                frames,
                sample_rate: pick.sample_rate,
            });
        },
        err,
        None,
    )
}
