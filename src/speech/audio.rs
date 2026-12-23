//! Microphone capture. The stream only exists between `start` and `stop`,
//! so the microphone is closed (and costs nothing) the rest of the time.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{InputCallbackInfo, SampleFormat, Stream};

use crate::speech::transcriber::SAMPLE_RATE;
use crate::speech::weak_mic::Cleaner;

pub struct Recording {
    /// `None` when a test recording is played instead of the microphone.
    stream: Option<Stream>,
    buffer: Arc<Mutex<Vec<f32>>>,
    rate: u32,
    stop_test: Arc<std::sync::atomic::AtomicBool>,
    /// Lab "Weak microphone": silences the noise between words on its way into `buffer`.
    cleaner: Option<Arc<Mutex<Cleaner>>>,
}

/// Names of the microphones the system currently offers.
pub fn microphones() -> Vec<String> {
    let Ok(devices) = cpal::default_host().input_devices() else { return Vec::new() };
    let mut names: Vec<String> = devices.filter_map(|d| device_name(&d)).collect();
    names.sort();
    names.dedup();
    names
}

fn device_name(device: &cpal::Device) -> Option<String> {
    device.description().ok().map(|d| d.name().to_string())
}

/// Opens the chosen microphone (or the system default) and starts recording.
/// Falls back to the default when the chosen one isn't connected. `clean` makes the
/// moments without speech silent (Lab "Weak microphone").
pub fn start(microphone: Option<&str>, clean: bool) -> Result<Recording> {
    if let Ok(path) = std::env::var("ME_VOICE_TEST_WAV") {
        return start_test_recording(&path, clean);
    }
    let host = cpal::default_host();
    // Check the default device first: when the user's chosen microphone is already the default,
    // this avoids enumerating every audio endpoint on the system on every shortcut press.
    let default_dev = host.default_input_device();
    let chosen = microphone.and_then(|wanted| {
        if default_dev.as_ref().and_then(device_name).as_deref() == Some(wanted) {
            return None;
        }
        host.input_devices().ok()?.find(|d| device_name(d).as_deref() == Some(wanted))
    });
    let device = chosen
        .or(default_dev)
        .ok_or_else(|| anyhow!("no microphone found"))?;
    let supported = device.default_input_config()?;
    let input_rate = supported.sample_rate();
    let channels = supported.channels() as usize;
    let config = supported.config();
    // Exact integer multiples of 16 kHz (48 kHz, 32 kHz, 16 kHz — nearly all microphones)
    // are downsampled inline in the callback, cutting RAM 3x and making snapshots zero-resample.
    let target = SAMPLE_RATE as u32;
    let decimate = if input_rate >= target && input_rate % target == 0 {
        (input_rate / target) as usize
    } else {
        1
    };
    let stored_rate = if decimate > 1 { target } else { input_rate };
    let cleaner = clean.then(|| Arc::new(Mutex::new(Cleaner::new(stored_rate))));
    let buffer = Arc::new(Mutex::new(Vec::with_capacity(stored_rate as usize * 30)));
    let on_error = |e: cpal::Error| crate::app::log::write(&format!("microphone: {e}"));

    let stream = match supported.sample_format() {
        SampleFormat::F32 => {
            let buf = buffer.clone();
            let clean = cleaner.clone();
            let mut dec = Decimator::new(decimate);
            device.build_input_stream(
                config,
                move |data: &[f32], _: &InputCallbackInfo| push_mono(&buf, clean.as_deref(), &mut dec, data, channels, |s| s),
                on_error,
                None,
            )?
        }
        SampleFormat::I16 => {
            let buf = buffer.clone();
            let clean = cleaner.clone();
            let mut dec = Decimator::new(decimate);
            device.build_input_stream(
                config,
                move |data: &[i16], _: &InputCallbackInfo| {
                    push_mono(&buf, clean.as_deref(), &mut dec, data, channels, |s| s as f32 / i16::MAX as f32)
                },
                on_error,
                None,
            )?
        }
        SampleFormat::I32 => {
            let buf = buffer.clone();
            let clean = cleaner.clone();
            let mut dec = Decimator::new(decimate);
            device.build_input_stream(
                config,
                move |data: &[i32], _: &InputCallbackInfo| {
                    push_mono(&buf, clean.as_deref(), &mut dec, data, channels, |s| s as f32 / i32::MAX as f32)
                },
                on_error,
                None,
            )?
        }
        other => return Err(anyhow!("unsupported microphone sample format {other:?}")),
    };
    stream.play()?;
    Ok(Recording {
        stream: Some(stream),
        buffer,
        rate: if clean { target } else { stored_rate },
        stop_test: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        cleaner,
    })
}

/// Streaming integer-factor boxcar decimator (e.g. 48 kHz -> 16 kHz averages 3 samples).
struct Decimator {
    factor: usize,
    inv: f32,
    acc: f32,
    count: usize,
}

impl Decimator {
    fn new(factor: usize) -> Self {
        let factor = factor.max(1);
        Self { factor, inv: 1.0 / factor as f32, acc: 0.0, count: 0 }
    }

    #[inline]
    fn push(&mut self, sample: f32, out: &mut Vec<f32>) {
        if self.factor == 1 {
            out.push(sample);
            return;
        }
        self.acc += sample;
        self.count += 1;
        if self.count == self.factor {
            out.push(self.acc * self.inv);
            self.acc = 0.0;
            self.count = 0;
        }
    }
}

fn push_mono<T: Copy>(
    buf: &Mutex<Vec<f32>>,
    cleaner: Option<&Mutex<Cleaner>>,
    dec: &mut Decimator,
    data: &[T],
    channels: usize,
    to_f32: impl Fn(T) -> f32,
) {
    let ch = channels.max(1);
    let inv_ch = 1.0 / ch as f32;
    let mono = data.chunks(ch).map(|frame| frame.iter().map(|&s| to_f32(s)).sum::<f32>() * inv_ch);
    if let Some(cleaner) = cleaner {
        let mut samples = Vec::new();
        mono.for_each(|s| dec.push(s, &mut samples));
        // Always the cleaner first, then the buffer, and both held until the sound has moved from
        // one to the other: a copy made in between would miss a bit.
        let mut cleaner = cleaner.lock().unwrap();
        let mut cleaned = Vec::new();
        cleaner.push(&samples, &mut cleaned);
        buf.lock().unwrap().extend_from_slice(&cleaned);
        return;
    }
    let mut buf = buf.lock().unwrap();
    mono.for_each(|s| dec.push(s, &mut buf));
}

impl Recording {
    /// True when the last ~2 seconds are louder than `level`.
    pub fn has_sound(&self, level: f32) -> bool {
        has_sound_at(&self.buffer.lock().unwrap(), self.rate, level)
    }

    /// How long it has been quiet at the end of the recording. `None` until any speech.
    pub fn silent_for(&self, level: f32) -> Option<Duration> {
        silent_for(&self.buffer.lock().unwrap(), self.rate, level)
    }

    pub fn seconds(&self) -> f32 {
        self.buffer.lock().unwrap().len() as f32 / self.rate as f32
    }

    /// Copy of everything recorded so far as 16 kHz mono (for live transcription).
    pub fn snapshot(&self) -> Vec<f32> {
        let cleaner = self.cleaner.as_ref().map(|c| c.lock().unwrap());
        let mut samples = self.buffer.lock().unwrap().clone();
        if let Some(cleaner) = cleaner {
            // Also what the cleaner still holds back; the recording itself goes on.
            cleaner.clone().finish(&mut samples);
        }
        resample(&samples, self.rate, SAMPLE_RATE as u32)
    }

    /// Like `snapshot`, but only from 16 kHz sample `start` on (cheaper for long recordings).
    pub fn snapshot_from(&self, start: usize) -> Vec<f32> {
        let buf = self.buffer.lock().unwrap();
        let from = (start as u64 * self.rate as u64 / SAMPLE_RATE as u64) as usize;
        resample(&buf[from.min(buf.len())..], self.rate, SAMPLE_RATE as u32)
    }

    /// Loudness of the last ~2 seconds as `n` values from 0.0 to 1.0 (for the sound wave).
    pub fn levels(&self, n: usize) -> Vec<f32> {
        let held_back = self.cleaner.as_ref().map(|c| c.lock().unwrap().held_back()).unwrap_or_default();
        let buffer = self.buffer.lock().unwrap();
        if held_back.is_empty() {
            return levels_of(&buffer, self.rate, n);
        }
        // Without it the wave would stand still for the first second.
        let recent = buffer.len().saturating_sub(self.rate as usize * 2);
        levels_of(&[&buffer[recent..], &held_back].concat(), self.rate, n)
    }

    /// Stops recording, closes the microphone and returns 16 kHz mono audio.
    pub fn stop(self) -> Vec<f32> {
        self.stop_from(0)
    }

    /// Stops recording, closes the microphone and returns 16 kHz mono audio from 16 kHz sample `start` on.
    /// The OS audio stream is torn down on a background thread so transcription can begin immediately.
    pub fn stop_from(self, start: usize) -> Vec<f32> {
        self.stop_test.store(true, std::sync::atomic::Ordering::Relaxed);
        let cleaner = self.cleaner.as_ref().map(|c| c.lock().unwrap());
        let mut samples = std::mem::take(&mut *self.buffer.lock().unwrap());
        if let Some(mut cleaner) = cleaner {
            cleaner.finish(&mut samples);
        }
        if let Some(stream) = self.stream {
            std::thread::spawn(move || {
                let _ = stream.pause();
                drop(stream);
            });
        }
        let from = (start as u64 * self.rate as u64 / SAMPLE_RATE as u64) as usize;
        resample(&samples[from.min(samples.len())..], self.rate, SAMPLE_RATE as u32)
    }
}

/// Testing: `ME_VOICE_TEST_WAV=<16 kHz wav>` plays that file in real time as if it came
/// from the microphone (end-to-end tests without a person talking or sound playing).
fn start_test_recording(path: &str, clean: bool) -> Result<Recording> {
    let mut reader = hound::WavReader::open(path)?;
    let spec = reader.spec();
    let full_scale = (1i64 << (spec.bits_per_sample - 1)) as f32;
    let samples: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Int => reader.samples::<i32>().filter_map(Result::ok).map(|v| v as f32 / full_scale).collect(),
        hound::SampleFormat::Float => reader.samples::<f32>().filter_map(Result::ok).collect(),
    };
    let rate = spec.sample_rate;
    let buffer = Arc::new(Mutex::new(Vec::new()));
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cleaner = clean.then(|| Arc::new(Mutex::new(Cleaner::new(rate))));
    let (buf, flag, clean) = (buffer.clone(), stop.clone(), cleaner.clone());
    std::thread::spawn(move || {
        let chunk = rate as usize / 50; // 20 ms
        for part in samples.chunks(chunk).chain(std::iter::repeat_n(&[0.0f32; 320][..], 500)) {
            if flag.load(std::sync::atomic::Ordering::Relaxed) {
                break;
            }
            push_mono(&buf, clean.as_deref(), &mut Decimator::new(1), part, 1, |s| s);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    });
    let rate = if cleaner.is_some() { SAMPLE_RATE as u32 } else { rate };
    Ok(Recording { stream: None, buffer, rate, stop_test: stop, cleaner })
}

/// Loudness of the last ~2 seconds of `samples` as `n` values from 0.0 to 1.0.
pub fn levels_of(samples: &[f32], rate: u32, n: usize) -> Vec<f32> {
    let window = (rate as usize * 2 / n).max(1);
    let start = samples.len().saturating_sub(window * n);
    let recent = &samples[start..];
    let missing = n - recent.len() / window;
    let mut out = vec![0.0; missing];
    out.extend(recent.chunks(window).take(n - missing).map(|c| {
        let rms = (c.iter().map(|s| s * s).sum::<f32>() / c.len() as f32).sqrt();
        // Square root makes quiet speech visible without loud speech clipping.
        (rms * 6.0).sqrt().min(1.0)
    }));
    out
}

/// Default for the silence level setting: louder than this counts as speech.
/// The bar is deliberately low: quiet microphones must still get a live preview.
pub const DEFAULT_SILENCE_LEVEL: f32 = 0.04;

/// True when the last ~2 seconds hold anything worth recognising (not near-silence).
pub fn has_sound(samples: &[f32], rate: u32) -> bool {
    has_sound_at(samples, rate, DEFAULT_SILENCE_LEVEL)
}

pub fn has_sound_at(samples: &[f32], rate: u32, level: f32) -> bool {
    levels_of(samples, rate, 8).iter().copied().fold(0.0, f32::max) >= level
}

/// Length of one analysis frame for silence detection (20 ms).
fn frame_len(rate: u32) -> usize {
    (rate as usize * 20 / 1000).max(1)
}

/// Loudness of one frame on the same 0.0 to 1.0 scale as `levels_of`.
fn frame_level(frame: &[f32]) -> f32 {
    let rms = (frame.iter().map(|s| s * s).sum::<f32>() / frame.len().max(1) as f32).sqrt();
    (rms * 6.0).sqrt().min(1.0)
}

/// How long the audio has been quiet at its end; `None` when no frame is louder than `level`.
fn silent_for(samples: &[f32], rate: u32, level: f32) -> Option<Duration> {
    let mut quiet = 0;
    for frame in samples.rchunks(frame_len(rate)) {
        if frame_level(frame) >= level {
            return Some(Duration::from_secs_f64(quiet as f64 / rate as f64));
        }
        quiet += frame.len();
    }
    None
}

/// Silence kept before and after speech (200 ms, in 20 ms frames).
const SPEECH_PAD_FRAMES: usize = 10;
/// Pauses longer than this (1 s) are shortened.
const LONG_PAUSE_FRAMES: usize = 50;
/// A shortened pause keeps this much silence (300 ms).
const SHORT_PAUSE_FRAMES: usize = 15;

/// Removes silence before and after speech and shortens long pauses inside it.
/// Works on 16 kHz audio. Returns nothing when there is no speech at all.
pub fn trim_silence(samples: &[f32], level: f32) -> Vec<f32> {
    let size = frame_len(SAMPLE_RATE as u32);
    let speech: Vec<bool> = samples.chunks(size).map(|f| frame_level(f) >= level).collect();
    let runs = speech_runs(&speech);
    let (Some(first), Some(last)) = (runs.first(), runs.last()) else { return Vec::new() };
    // Frame ranges to copy, in order. In a long pause only its first and last part stay.
    let mut ranges = Vec::new();
    let mut cursor = first.0.saturating_sub(SPEECH_PAD_FRAMES);
    for pair in runs.windows(2) {
        let (prev_end, next_start) = (pair[0].1, pair[1].0);
        if next_start - prev_end > LONG_PAUSE_FRAMES {
            let head = SHORT_PAUSE_FRAMES / 2;
            ranges.push((cursor, prev_end + head));
            cursor = next_start - (SHORT_PAUSE_FRAMES - head);
        }
    }
    ranges.push((cursor, (last.1 + SPEECH_PAD_FRAMES).min(speech.len())));
    ranges
        .iter()
        .flat_map(|&(from, to)| samples[from * size..(to * size).min(samples.len())].iter().copied())
        .collect()
}

/// Lab "Quiet voice": raises soft speech to a normal level (at most 10x). Normal speech stays as
/// it is, and so does near-silence, or the model would make up words from the noise.
pub fn boost_quiet(samples: &[f32]) -> Vec<f32> {
    const TARGET: f32 = 0.08;
    const MAX_GAIN: f32 = 10.0;
    const NOISE: f32 = 0.0008;
    let rms = |f: &[f32]| (f.iter().map(|s| s * s).sum::<f32>() / f.len().max(1) as f32).sqrt();
    let mut loudness: Vec<f32> = samples.chunks(frame_len(SAMPLE_RATE as u32)).map(rms).collect();
    loudness.sort_by(f32::total_cmp);
    // The louder moments are the voice; the very loudest may be a click or a bump.
    let voice = loudness.get(loudness.len() * 9 / 10).copied().unwrap_or(0.0);
    if voice < NOISE || voice >= TARGET {
        return samples.to_vec();
    }
    let gain = (TARGET / voice).min(MAX_GAIN);
    samples.iter().map(|s| (s * gain).clamp(-1.0, 1.0)).collect()
}

/// Finds the quietest 40 ms split point within the last `search_tail` samples of 16 kHz audio.
/// Used as a last-resort chunk boundary during long continuous speech without pauses.
pub fn quietest_split(samples: &[f32], search_tail: usize) -> usize {
    let win = (SAMPLE_RATE * 40 / 1000).max(1);
    if samples.len() <= win {
        return samples.len();
    }
    let start = samples.len().saturating_sub(search_tail.max(win));
    let mut best_pos = samples.len();
    let mut best_energy = f32::MAX;
    let mut pos = start;
    while pos + win <= samples.len() {
        let energy: f32 = samples[pos..pos + win].iter().map(|s| s * s).sum();
        if energy < best_energy {
            best_energy = energy;
            best_pos = pos + win / 2;
        }
        pos += win / 2;
    }
    best_pos
}

/// Runs of `true` as `(start, end)` frame indices, end exclusive.
fn speech_runs(speech: &[bool]) -> Vec<(usize, usize)> {
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for (i, &on) in speech.iter().enumerate() {
        if !on {
            continue;
        }
        if let Some(run) = runs.last_mut().filter(|r| r.1 == i) {
            run.1 = i + 1;
        } else {
            runs.push((i, i + 1));
        }
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: usize = SAMPLE_RATE;

    /// Silence or a 440 Hz tone, in seconds.
    fn part(seconds: f32, tone: bool) -> Vec<f32> {
        (0..(seconds * RATE as f32) as usize)
            .map(|i| if tone { 0.5 * (i as f32 * 2.0 * std::f32::consts::PI * 440.0 / RATE as f32).sin() } else { 0.0 })
            .collect()
    }

    fn join(parts: &[Vec<f32>]) -> Vec<f32> {
        parts.concat()
    }

    #[test]
    fn only_soft_speech_is_boosted() {
        let tone = |level: f32| -> Vec<f32> { (0..RATE).map(|i| level * (i as f32 * 0.2).sin()).collect() };
        let peak = |s: &[f32]| s.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        let soft = boost_quiet(&tone(0.02));
        assert!(peak(&soft) > 0.1 && peak(&soft) < 0.13, "{}", peak(&soft));
        assert_eq!(boost_quiet(&tone(0.3)), tone(0.3));
        assert_eq!(boost_quiet(&tone(0.0005)), tone(0.0005));
        assert!(boost_quiet(&[]).is_empty());
    }

    #[test]
    fn silence_trims_to_nothing() {
        assert!(trim_silence(&part(2.0, false), DEFAULT_SILENCE_LEVEL).is_empty());
    }

    #[test]
    fn leading_and_trailing_silence_is_cut_but_speech_padded() {
        let input = join(&[part(1.0, false), part(1.0, true), part(1.0, false)]);
        let out = trim_silence(&input, DEFAULT_SILENCE_LEVEL).len() as f32 / RATE as f32;
        assert!((out - 1.4).abs() < 0.05, "got {out} s");
    }

    #[test]
    fn long_pause_is_shortened_to_300_ms() {
        let input = join(&[part(0.5, false), part(0.5, true), part(3.0, false), part(0.5, true), part(0.5, false)]);
        let out = trim_silence(&input, DEFAULT_SILENCE_LEVEL).len() as f32 / RATE as f32;
        // Speech 1.0 s, pause 0.3 s, plus 200 ms padding on both ends.
        assert!((out - 1.7).abs() < 0.05, "got {out} s");
    }

    #[test]
    fn short_pause_is_kept() {
        let input = join(&[part(0.5, true), part(0.5, false), part(0.5, true)]);
        let out = trim_silence(&input, DEFAULT_SILENCE_LEVEL).len() as f32 / RATE as f32;
        assert!((out - 1.5).abs() < 0.05, "got {out} s");
    }

    #[test]
    fn silent_for_counts_quiet_end_only() {
        let input = join(&[part(0.5, true), part(1.0, false)]);
        let quiet = silent_for(&input, RATE as u32, DEFAULT_SILENCE_LEVEL).unwrap().as_secs_f32();
        assert!((quiet - 1.0).abs() < 0.03, "got {quiet} s");
        assert!(silent_for(&part(1.0, false), RATE as u32, DEFAULT_SILENCE_LEVEL).is_none());
    }

    #[test]
    fn decimator_matches_integer_resample() {
        let input: Vec<f32> = (0..480).map(|i| (i as f32 * 0.1).sin()).collect();
        let mut dec = Decimator::new(3);
        let mut out = Vec::new();
        for &s in &input {
            dec.push(s, &mut out);
        }
        let expected = resample(&input, 48_000, 16_000);
        assert_eq!(out.len(), expected.len());
        for (a, b) in out.iter().zip(expected.iter()) {
            assert!((a - b).abs() < 1e-6);
        }
    }

    #[test]
    fn quietest_split_finds_silence_dip() {
        let input = join(&[part(2.0, true), part(0.1, false), part(0.9, true)]);
        let cut = quietest_split(&input, RATE * 2);
        let sec = cut as f32 / RATE as f32;
        assert!((sec - 2.05).abs() < 0.06, "got {sec} s");
    }
}

/// Resampling to 16 kHz for Whisper; uses block averaging for exact integer ratios (e.g. 48 -> 16 kHz).
fn resample(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || input.is_empty() {
        return input.to_vec();
    }
    if from > to && from % to == 0 {
        let factor = (from / to) as usize;
        let inv = 1.0 / factor as f32;
        return input
            .chunks_exact(factor)
            .map(|c| c.iter().sum::<f32>() * inv)
            .collect();
    }
    let ratio = from as f64 / to as f64;
    let len = (input.len() as f64 / ratio) as usize;
    (0..len)
        .map(|i| {
            let pos = i as f64 * ratio;
            let idx = pos as usize;
            let frac = (pos - idx as f64) as f32;
            let a = input[idx];
            let b = *input.get(idx + 1).unwrap_or(&a);
            a + (b - a) * frac
        })
        .collect()
}
