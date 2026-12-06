//! Microphone capture through WASAPI (cpal). The stream lives on its own
//! thread for as long as the recorder is held; samples are downmixed to mono
//! in the audio callback, kept in memory only, and resampled to the rate the
//! speech model wants when the recording stops.

use crate::platform::audio::{Recording, Samples, downmix, resample};
use cpal::{
    FromSample, SampleFormat, SizedSample, StreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use std::{
    sync::{Arc, Mutex, mpsc},
    thread::JoinHandle,
    time::Duration,
};

pub const MIC_UNAVAILABLE: &str =
    "Clickiee can\u{2019}t use the microphone. Check Windows Settings \u{203A} Privacy & security \u{203A} Microphone.";

/// An open microphone. Call [`Recorder::finish`] for the audio, or drop it
/// (or call [`Recorder::discard`]) to close the microphone and wipe the audio.
pub struct Recorder {
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
    buffer: Arc<Mutex<Samples>>,
    rate: u32,
}

impl Recorder {
    /// Opens the default input device and starts recording at once. At most
    /// `max` of audio is kept; anything after that is ignored.
    pub fn start(max: Duration) -> Result<Self, String> {
        let (stop, stopped) = mpsc::channel::<()>();
        let (ready, opened) = mpsc::channel::<Result<u32, String>>();
        // Filled once the device rate is known, so its capacity matches `max`.
        let buffer = Arc::new(Mutex::new(Samples::default()));
        let shared = Arc::clone(&buffer);
        let thread = std::thread::Builder::new()
            .name("clickiee-mic".into())
            .spawn(move || {
                let stream = match open(&shared, max) {
                    Ok((stream, rate)) => {
                        let _ = ready.send(Ok(rate));
                        stream
                    }
                    Err(error) => {
                        let _ = ready.send(Err(error));
                        return;
                    }
                };
                // Wait for finish, discard or drop; then close the device.
                let _ = stopped.recv();
                drop(stream);
            })
            .map_err(|_| MIC_UNAVAILABLE.to_owned())?;
        let rate = match opened.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(rate)) => rate,
            Ok(Err(error)) => {
                let _ = thread.join();
                return Err(error);
            }
            Err(_) => {
                drop(stop);
                return Err(MIC_UNAVAILABLE.into());
            }
        };
        Ok(Self { stop: Some(stop), thread: Some(thread), buffer, rate })
    }

    /// Closes the microphone and returns the audio as mono samples at `rate` Hz.
    pub fn finish(mut self, rate: u32) -> Recording {
        self.close();
        let captured = std::mem::take(&mut *self.buffer.lock().unwrap());
        Recording { samples: resample(captured.as_slice(), self.rate, rate), rate }
    }

    /// Closes the microphone and wipes the audio.
    pub fn discard(self) {}

    /// The loudness (RMS) of the latest `window` of audio, or `None` until
    /// the microphone has delivered any.
    pub fn level(&self, window: Duration) -> Option<f32> {
        let samples = self.buffer.lock().unwrap();
        let all = samples.as_slice();
        if all.is_empty() {
            return None;
        }
        let count = ((f64::from(self.rate) * window.as_secs_f64()) as usize).clamp(1, all.len());
        let recent = &all[all.len() - count..];
        Some((recent.iter().map(|sample| sample * sample).sum::<f32>() / recent.len() as f32).sqrt())
    }

    fn close(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.close();
        self.buffer.lock().unwrap().wipe();
    }
}

fn open(buffer: &Arc<Mutex<Samples>>, max: Duration) -> Result<(cpal::Stream, u32), String> {
    let device = cpal::default_host()
        .default_input_device()
        .ok_or_else(|| MIC_UNAVAILABLE.to_owned())?;
    let supported = device.default_input_config().map_err(|_| MIC_UNAVAILABLE.to_owned())?;
    let config: StreamConfig = supported.config();
    let rate = config.sample_rate;
    let limit = (f64::from(rate) * max.as_secs_f64()).ceil() as usize;
    *buffer.lock().unwrap() = Samples::with_capacity(limit);
    let stream = match supported.sample_format() {
        SampleFormat::F32 => build::<f32>(&device, &config, buffer, limit),
        SampleFormat::F64 => build::<f64>(&device, &config, buffer, limit),
        SampleFormat::I16 => build::<i16>(&device, &config, buffer, limit),
        SampleFormat::I32 => build::<i32>(&device, &config, buffer, limit),
        SampleFormat::U16 => build::<u16>(&device, &config, buffer, limit),
        SampleFormat::U8 => build::<u8>(&device, &config, buffer, limit),
        _ => Err(MIC_UNAVAILABLE.to_owned()),
    }?;
    stream.play().map_err(|_| MIC_UNAVAILABLE.to_owned())?;
    Ok((stream, rate))
}

fn build<T>(
    device: &cpal::Device,
    config: &StreamConfig,
    buffer: &Arc<Mutex<Samples>>,
    limit: usize,
) -> Result<cpal::Stream, String>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels);
    let buffer = Arc::clone(buffer);
    let mut floats: Vec<f32> = Vec::new();
    device
        .build_input_stream::<T, _, _>(
            *config,
            move |data: &[T], _| {
                floats.clear();
                floats.extend(data.iter().map(|sample| f32::from_sample_(*sample)));
                if let Ok(mut samples) = buffer.lock() {
                    samples.extend_up_to(downmix(&floats, channels), limit);
                }
                // The scratch copy is overwritten on the next callback; wipe it anyway.
                for value in &mut floats {
                    unsafe { std::ptr::write_volatile(value, 0.0) };
                }
            },
            |_| {},
            None,
        )
        .map_err(|_| MIC_UNAVAILABLE.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Speak for two seconds after starting.
    #[test]
    #[ignore = "needs a microphone"]
    fn voice_mic_live() {
        let recorder = Recorder::start(Duration::from_secs(5)).expect("microphone");
        std::thread::sleep(Duration::from_secs(2));
        let recording = recorder.finish(16_000);
        let seconds = recording.duration().as_secs_f32();
        assert!((1.5..=2.6).contains(&seconds), "recorded {seconds} s");
        let peak = recording.samples.as_slice().iter().fold(0f32, |peak, s| peak.max(s.abs()));
        eprintln!("recorded {seconds:.2} s, peak {peak:.3}");
    }

    #[test]
    #[ignore = "needs a microphone"]
    fn voice_mic_live_respects_the_cap() {
        let recorder = Recorder::start(Duration::from_millis(500)).expect("microphone");
        std::thread::sleep(Duration::from_secs(1));
        let recording = recorder.finish(16_000);
        assert!(recording.duration() <= Duration::from_millis(510));
    }
}
