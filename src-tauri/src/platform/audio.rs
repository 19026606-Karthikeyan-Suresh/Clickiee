//! Raw microphone audio. Like [`super::Frame`], a [`Recording`] never leaves
//! Rust: it is only handed to the local speech-to-text model, and its buffer
//! is zeroed on drop so speech does not linger in freed memory.

/// Mono samples in `-1.0..=1.0`, wiped on drop.
#[derive(Default)]
pub struct Samples(Vec<f32>);

impl Samples {
    pub fn with_capacity(capacity: usize) -> Self {
        Self(Vec::with_capacity(capacity))
    }

    pub fn as_slice(&self) -> &[f32] {
        &self.0
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Appends at most `limit - len` samples; returns how many were taken.
    pub fn extend_up_to(&mut self, samples: impl IntoIterator<Item = f32>, limit: usize) -> usize {
        let room = limit.saturating_sub(self.0.len());
        let before = self.0.len();
        self.0.extend(samples.into_iter().take(room));
        self.0.len() - before
    }

    /// Wipes the samples now and empties the buffer.
    pub fn wipe(&mut self) {
        for sample in &mut self.0 {
            // Volatile writes keep the optimizer from eliding the wipe of a dying buffer.
            unsafe { std::ptr::write_volatile(sample, 0.0) };
        }
        self.0.clear();
    }
}

impl Drop for Samples {
    fn drop(&mut self) {
        self.wipe();
    }
}

/// A finished recording: mono samples at `rate` Hz.
pub struct Recording {
    pub samples: Samples,
    pub rate: u32,
}

impl Recording {
    #[cfg(test)]
    pub fn duration(&self) -> std::time::Duration {
        if self.rate == 0 {
            return std::time::Duration::ZERO;
        }
        std::time::Duration::from_secs_f64(self.samples.len() as f64 / f64::from(self.rate))
    }
}

/// Averages interleaved frames of `channels` samples into mono.
pub fn downmix(interleaved: &[f32], channels: usize) -> impl Iterator<Item = f32> + '_ {
    let channels = channels.max(1);
    interleaved
        .chunks_exact(channels)
        .map(move |frame| frame.iter().sum::<f32>() / channels as f32)
}

/// Linear resampling from `from` Hz to `to` Hz. Good enough for speech
/// recognition; the output is clamped to `-1.0..=1.0`.
pub fn resample(input: &[f32], from: u32, to: u32) -> Samples {
    if input.is_empty() || from == 0 || to == 0 {
        return Samples::default();
    }
    let length = ((input.len() as u64 * u64::from(to)) / u64::from(from)).max(1) as usize;
    let mut out = Samples::with_capacity(length);
    let step = f64::from(from) / f64::from(to);
    let last = input.len() - 1;
    out.extend_up_to(
        (0..length).map(|i| {
            let position = i as f64 * step;
            let index = (position.floor() as usize).min(last);
            let next = (index + 1).min(last);
            let fraction = (position - index as f64) as f32;
            (input[index] + (input[next] - input[index]) * fraction).clamp(-1.0, 1.0)
        }),
        length,
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stereo_frames_are_averaged() {
        let mono: Vec<f32> = downmix(&[1.0, 0.0, -0.5, -0.5, 0.25, 0.75], 2).collect();
        assert_eq!(mono, [0.5, -0.5, 0.5]);
    }

    #[test]
    fn a_trailing_partial_frame_is_dropped() {
        assert_eq!(downmix(&[0.2, 0.4, 0.9], 2).count(), 1);
        assert_eq!(downmix(&[0.2, 0.4], 0).count(), 2);
    }

    #[test]
    fn resampling_48k_to_16k_keeps_a_third_of_the_samples() {
        let input: Vec<f32> = (0..48_000).map(|i| (i as f32 / 48_000.0) - 0.5).collect();
        let out = resample(&input, 48_000, 16_000);
        assert_eq!(out.len(), 16_000);
        assert!((out.as_slice()[8_000] - input[24_000]).abs() < 1e-4);
    }

    #[test]
    fn resampling_interpolates_between_samples() {
        let out = resample(&[0.0, 1.0], 1, 2);
        assert_eq!(out.as_slice(), [0.0, 0.5, 1.0, 1.0]);
    }

    #[test]
    fn resampling_clamps_and_handles_empty_input() {
        assert_eq!(resample(&[3.0, -3.0], 16_000, 16_000).as_slice(), [1.0, -1.0]);
        assert!(resample(&[], 48_000, 16_000).is_empty());
        assert!(resample(&[0.1], 0, 16_000).is_empty());
    }

    #[test]
    fn samples_stop_at_the_limit_and_wipe() {
        let mut samples = Samples::default();
        assert_eq!(samples.extend_up_to([0.1; 5], 3), 3);
        assert_eq!(samples.extend_up_to([0.1; 5], 3), 0);
        samples.wipe();
        assert!(samples.is_empty());
    }

    #[test]
    fn recording_length_follows_the_rate() {
        let mut samples = Samples::default();
        samples.extend_up_to([0.0; 8_000], 8_000);
        let recording = Recording { samples, rate: 16_000 };
        assert_eq!(recording.duration(), std::time::Duration::from_millis(500));
    }
}
