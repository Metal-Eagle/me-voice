//! Lab "Weak microphone": for laptops with a noisy or soft microphone. In constant noise the
//! silence detection never hears a pause, so nothing is trimmed, split or stopped. Here the noise
//! is learned while recording, and the moments that are only noise become really silent.
//!
//! The speech itself is left exactly as it is. Lowering the noise in it, a rumble filter and a
//! sharper resampler were all measured with Parakeet and Whisper: none helped, and
//! the first and the last caused more mistakes than the noise did.

use std::collections::VecDeque;
use std::f32::consts::PI;

use crate::speech::transcriber::SAMPLE_RATE;

/// Silence level to use with cleaned sound: silence is really silent there, so the softest
/// speech counts too.
pub const SILENCE_LEVEL: f32 = 0.005;

/// One analysis frame (32 ms) and the step between frames (16 ms).
const FRAME: usize = 512;
const HOP: usize = 256;
const BINS: usize = FRAME / 2 + 1;
/// Steps looked at before the first sound comes out (~0.7 s), to know the noise first. Shorter,
/// and the first word is lost when you talk right away.
const WARM_UP: usize = 45;
/// The noise is the quietest each frequency got in the last ~10 s: 40 blocks of 16 steps. With a
/// short window (1.5 s) your voice counts as noise as soon as you talk without a pause.
const BLOCK_STEPS: usize = 16;
const BLOCKS: usize = 40;
/// Steps not used to learn the noise (~0.16 s) after the microphone starts or was muted: it
/// often begins with silence or a fade-in.
const START_UP: usize = 10;
/// Quieter than this (power per frequency; about 0.00004 of full scale) isn't noise but a muted
/// microphone or a driver that silences it: nothing to learn from.
const MUTED: f32 = 4e-7;
/// The quietest moment lies below the average noise by about this factor (power).
const MINIMUM_BIAS: f32 = 2.0;
/// Steps kept before and after speech (~0.3 s), so soft starts and ends of words stay.
const KEEP_BEFORE: usize = 18;
const KEEP_AFTER: usize = 20;
/// Steps in a row that must stand out: fewer is a click or chance.
const SPEECH_STEPS: usize = 3;
/// Bands for telling speech from noise: 16 of 250 Hz, from 220 Hz up.
const BANDS: usize = 16;
const BAND_BINS: usize = 8;
const FIRST_BAND_BIN: usize = 7;
/// How far the loudest quarter of the bands must stand out from the noise (dB) to be speech.
/// Measured on speech in fan noise, hiss and echo: at most 0.5% of the speech is lost.
const SPEECH_DB: f32 = 4.0;

/// Takes out the silence made here, right before the sound goes to a speech model. What stays
/// around the words is natural sound: with stretches of perfect silence in between, Parakeet
/// left out the ends of sentences.
pub fn without_silence(samples: &[f32]) -> Vec<f32> {
    // Whole runs only: a single 0.0 can be sound passing through zero.
    samples.chunk_by(|a, b| (*a == 0.0) == (*b == 0.0)).filter(|run| run[0] != 0.0 || run.len() < HOP / 2).flatten().copied().collect()
}

#[derive(Clone)]
pub struct Cleaner {
    resampler: Resampler,
    /// 16 kHz sound that isn't analysed yet, after the `HOP` samples before it.
    input: Vec<f32>,
    window: Vec<f32>,
    noise: NoiseTracker,
    /// Spectra and sound of the first moments, until the noise is known.
    warming: Vec<(Vec<f32>, Vec<f32>)>,
    warm: bool,
    /// How far each band stands out from the noise, smoothed over a few frames.
    bands: Vec<f32>,
    /// Steps waiting to see if speech follows, and whether each has speech.
    waiting: VecDeque<(Vec<f32>, bool)>,
    /// Steps still kept after the last speech.
    keep: usize,
    /// 0.0 = silent, 1.0 = open.
    gate: f32,
}

impl Cleaner {
    pub fn new(rate: u32) -> Self {
        Self {
            resampler: Resampler::new(rate, SAMPLE_RATE as u32),
            input: vec![0.0; HOP],
            window: (0..FRAME).map(|i| (PI * (i as f32 + 0.5) / FRAME as f32).sin()).collect(),
            noise: NoiseTracker::new(),
            warming: Vec::new(),
            warm: false,
            bands: vec![1.0; BANDS],
            waiting: VecDeque::new(),
            keep: 0,
            gate: 0.0,
        }
    }

    /// Takes sound at the rate given to `new` and adds the cleaned 16 kHz sound to `out`. That lags
    /// ~0.3 s behind (1 s at the start); `finish` gives the rest.
    pub fn push(&mut self, samples: &[f32], out: &mut Vec<f32>) {
        self.resampler.push(samples, &mut self.input);
        self.run(out);
    }

    /// The end of the recording: gives everything that was still held back.
    pub fn finish(&mut self, out: &mut Vec<f32>) {
        // The last bit doesn't fill a step: analyse it with silence behind it.
        let rest = self.input.len() - HOP;
        self.input.resize(FRAME, 0.0);
        self.run(out);
        self.end_warm_up(out);
        while let Some(step) = self.waiting.pop_front() {
            self.release(step, out);
        }
        out.truncate(out.len() + rest - HOP);
    }

    /// The newest sound, not given back yet and not cleaned (for the sound wave).
    pub fn held_back(&self) -> Vec<f32> {
        self.waiting.iter().map(|w| &w.0).chain(self.warming.iter().map(|w| &w.1)).flatten().copied().collect()
    }

    /// Analyses each full step together with the step before it.
    fn run(&mut self, out: &mut Vec<f32>) {
        let mut at = 0;
        while at + FRAME <= self.input.len() {
            let frame = &self.input[at..at + FRAME];
            let mut spectrum: Vec<Complex> = frame.iter().zip(&self.window).map(|(s, w)| (s * w, 0.0)).collect();
            fft(&mut spectrum);
            let power: Vec<f32> = spectrum[..BINS].iter().map(|c| c.0 * c.0 + c.1 * c.1).collect();
            let step = frame[HOP..].to_vec();
            at += HOP;
            self.noise.update(&power);
            if self.warm {
                self.judge(&power, step, out);
            } else {
                self.warming.push((power, step));
                if self.warming.len() >= WARM_UP {
                    self.end_warm_up(out);
                }
            }
        }
        self.input.drain(..at);
    }

    fn end_warm_up(&mut self, out: &mut Vec<f32>) {
        self.warm = true;
        for (power, step) in std::mem::take(&mut self.warming) {
            self.judge(&power, step, out);
        }
    }

    /// Marks a step as speech or not, and gives back the one that has waited long enough.
    fn judge(&mut self, power: &[f32], step: Vec<f32>, out: &mut Vec<f32>) {
        let speech = self.stands_out(power) >= SPEECH_DB;
        self.waiting.push_back((step, speech));
        if self.waiting.len() > KEEP_BEFORE {
            let step = self.waiting.pop_front().unwrap();
            self.release(step, out);
        }
    }

    /// How far the loudest quarter of the bands stands out from the noise, in dB. Speech is
    /// strong in a few bands at a time; in noise all of them stay close to it.
    fn stands_out(&mut self, power: &[f32]) -> f32 {
        for (b, band) in self.bands.iter_mut().enumerate() {
            let bins = FIRST_BAND_BIN + b * BAND_BINS..FIRST_BAND_BIN + (b + 1) * BAND_BINS;
            let sum = |v: &[f32]| v[bins.clone()].iter().sum::<f32>();
            *band = 0.7 * *band + 0.3 * sum(power) / sum(&self.noise.level);
        }
        let mut sorted = self.bands.clone();
        sorted.sort_by(|a, b| b.total_cmp(a));
        let loudest = BANDS / 4;
        10.0 * (sorted[..loudest].iter().sum::<f32>() / loudest as f32).max(1e-6).log10()
    }

    /// Gives one step back: as it is around speech, silent elsewhere, with a fade in between.
    fn release(&mut self, (step, speech): (Vec<f32>, bool), out: &mut Vec<f32>) {
        let mut run = 0;
        let coming = std::iter::once(speech).chain(self.waiting.iter().map(|w| w.1)).any(|speech| {
            run = if speech { run + 1 } else { 0 };
            run >= SPEECH_STEPS
        });
        self.keep = if coming { KEEP_AFTER } else { self.keep.saturating_sub(1) };
        let (from, to) = (self.gate, if self.keep > 0 { 1.0 } else { 0.0 });
        out.extend(step.iter().enumerate().map(|(i, s)| s * (from + (to - from) * i as f32 / HOP as f32)));
        self.gate = to;
    }
}

/// What a test recording says about the microphone, in dB below the loudest possible sound.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Check {
    /// `None` when there was no speech.
    voice: Option<f32>,
    /// `None` when there was no pause to measure it in.
    noise: Option<f32>,
    /// Part of the speech that is cut off because it's too loud.
    clipped: f32,
}

/// Measures a 16 kHz test recording.
pub fn check(sound: &[f32]) -> Check {
    let mut cleaned = Vec::new();
    let mut cleaner = Cleaner::new(SAMPLE_RATE as u32);
    cleaner.push(sound, &mut cleaned);
    cleaner.finish(&mut cleaned);
    // Silent after cleaning means noise, the rest is speech.
    let (mut voice, mut noise) = (Vec::new(), Vec::new());
    for (sound, cleaned) in sound.chunks(HOP).zip(cleaned.chunks(HOP)) {
        let part = if cleaned.iter().all(|s| *s == 0.0) { &mut noise } else { &mut voice };
        part.extend_from_slice(sound);
    }
    let db = |part: &[f32]| {
        let power = part.iter().map(|s| s * s).sum::<f32>() / part.len().max(1) as f32;
        (part.len() >= SAMPLE_RATE / 5).then(|| 10.0 * power.max(1e-10).log10())
    };
    let clipped = voice.iter().filter(|s| s.abs() >= 0.99).count() as f32 / voice.len().max(1) as f32;
    Check { voice: db(&voice), noise: db(&noise), clipped }
}

impl Check {
    /// What to do about it, worst problem first.
    pub fn advice(&self) -> String {
        let Some(voice) = self.voice else {
            return "I didn't hear you talk. Check that the right microphone is chosen on the Speech page and that it isn't muted.".into();
        };
        let numbers = match self.noise {
            Some(noise) => format!("Voice {voice:.0} dB, noise {noise:.0} dB."),
            None => format!("Voice {voice:.0} dB."),
        };
        let advice = if self.clipped > 0.001 {
            "Your voice is too loud for this microphone and gets cut off. Lower its volume in the sound settings of your computer."
        } else if voice < -50.0 {
            "Your voice comes in very softly. Turn up the microphone's volume in the sound settings of your computer, or sit closer."
        } else if self.noise.is_none() {
            "I didn't hear a pause. Try again with a short pause; if you did pause, the noise around you changes too much to tell it from speech."
        } else if self.noise.is_some_and(|noise| voice - noise < 15.0) {
            "There is a lot of noise. This experiment finds your pauses in it, but words can still be misheard: sit closer to the microphone, or use a headset."
        } else {
            "This sounds fine. You probably don't need this experiment."
        };
        format!("{numbers} {advice}")
    }
}

/// Follows the noise per frequency: speech has gaps, noise doesn't, so the quietest recent
/// moment of each frequency is noise.
#[derive(Clone)]
struct NoiseTracker {
    /// Loudness (power) of the noise.
    level: Vec<f32>,
    smooth: Vec<f32>,
    blocks: VecDeque<Vec<f32>>,
    current: Vec<f32>,
    /// Steps learned from, and steps since the microphone started or was muted.
    steps: usize,
    since_muted: usize,
}

impl NoiseTracker {
    fn new() -> Self {
        Self {
            level: vec![MUTED; BINS],
            smooth: Vec::new(),
            blocks: VecDeque::new(),
            current: vec![f32::MAX; BINS],
            steps: 0,
            since_muted: 0,
        }
    }

    fn update(&mut self, power: &[f32]) {
        if power.iter().sum::<f32>() < MUTED * BINS as f32 {
            self.since_muted = 0;
            return;
        }
        self.since_muted += 1;
        if self.since_muted == 1 {
            self.smooth = power.to_vec();
        }
        for k in 0..BINS {
            self.smooth[k] = 0.8 * self.smooth[k] + 0.2 * power[k];
        }
        if self.since_muted <= START_UP {
            return;
        }
        for k in 0..BINS {
            self.current[k] = self.current[k].min(self.smooth[k]);
            let quietest = self.blocks.iter().fold(self.current[k], |m, b| m.min(b[k]));
            self.level[k] = (quietest * MINIMUM_BIAS).max(MUTED);
        }
        self.steps += 1;
        if self.steps % BLOCK_STEPS == 0 {
            self.blocks.push_back(std::mem::replace(&mut self.current, vec![f32::MAX; BINS]));
            if self.blocks.len() > BLOCKS {
                self.blocks.pop_front();
            }
        }
    }
}

/// Changes the sample rate by drawing a line between samples, piece by piece. Only for rates
/// such as 44.1 kHz: whole multiples of 16 kHz are averaged before they get here.
#[derive(Clone)]
struct Resampler {
    /// Input samples per output sample.
    ratio: f64,
    /// Where the next output sample lies, counted from `previous`.
    next: f64,
    previous: Option<f32>,
}

impl Resampler {
    fn new(from: u32, to: u32) -> Self {
        Self { ratio: from as f64 / to as f64, next: 0.0, previous: None }
    }

    fn push(&mut self, samples: &[f32], out: &mut Vec<f32>) {
        if self.ratio == 1.0 {
            out.extend_from_slice(samples);
            return;
        }
        for &s in samples {
            if let Some(previous) = self.previous {
                while self.next < 1.0 {
                    out.push(previous + (s - previous) * self.next as f32);
                    self.next += self.ratio;
                }
                self.next -= 1.0;
            }
            self.previous = Some(s);
        }
    }
}

type Complex = (f32, f32);

/// In-place Fourier transform; the length must be a power of two.
fn fft(data: &mut [Complex]) {
    let n = data.len();
    let bits = n.trailing_zeros();
    for i in 0..n {
        let j = i.reverse_bits() >> (usize::BITS - bits);
        if i < j {
            data.swap(i, j);
        }
    }
    let mut size = 2;
    while size <= n {
        for k in 0..size / 2 {
            let (sin, cos) = (-2.0 * PI * k as f32 / size as f32).sin_cos();
            for start in (k..n).step_by(size) {
                let (a, b) = (data[start], data[start + size / 2]);
                let turned = (b.0 * cos - b.1 * sin, b.0 * sin + b.1 * cos);
                data[start] = (a.0 + turned.0, a.1 + turned.1);
                data[start + size / 2] = (a.0 - turned.0, a.1 - turned.1);
            }
        }
        size *= 2;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: usize = SAMPLE_RATE;

    /// Repeatable noise between -1.0 and 1.0.
    fn noise(len: usize, level: f32) -> Vec<f32> {
        let mut seed = 1u32;
        let mut next = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1 << 23) as f32 - 1.0
        };
        (0..len).map(|_| next() * level).collect()
    }

    /// Something like a voice: a 150 Hz tone with overtones, in syllables of 0.2 s.
    fn voice(seconds: f32, level: f32, rate: usize) -> Vec<f32> {
        (0..(seconds * rate as f32) as usize)
            .map(|i| {
                let t = i as f32 / rate as f32;
                let tone: f32 = (1..12).map(|h| (2.0 * PI * 150.0 * h as f32 * t).sin() / h as f32).sum();
                level * tone * (PI * t / 0.2).sin().abs()
            })
            .collect()
    }

    /// `before` seconds of noise, two of voice in that noise, `after` seconds of noise.
    fn noisy(before: f32, after: f32, level: f32) -> Vec<f32> {
        let mut sound = vec![0.0; (before * RATE as f32) as usize];
        sound.extend(voice(2.0, 0.05, RATE));
        sound.resize(sound.len() + (after * RATE as f32) as usize, 0.0);
        let hiss = noise(sound.len(), level);
        sound.iter().zip(hiss).map(|(s, n)| s + n).collect()
    }

    fn clean(sound: &[f32], rate: u32, chunk: usize) -> Vec<f32> {
        let mut cleaner = Cleaner::new(rate);
        let mut out = Vec::new();
        sound.chunks(chunk).for_each(|part| cleaner.push(part, &mut out));
        cleaner.finish(&mut out);
        out
    }

    fn rms(sound: &[f32]) -> f32 {
        (sound.iter().map(|s| s * s).sum::<f32>() / sound.len() as f32).sqrt()
    }

    #[test]
    fn noise_without_speech_becomes_silent() {
        let out = clean(&noise(RATE * 20, 0.02), RATE as u32, 160);
        let loud = out.iter().filter(|s| **s != 0.0).count();
        assert!(loud < RATE / 10, "{loud} samples kept");
    }

    #[test]
    fn speech_in_noise_stays_and_the_pause_after_it_is_found() {
        let sound = noisy(1.0, 2.0, 0.02);
        let out = clean(&sound, RATE as u32, 160);
        assert_eq!(out.len(), sound.len());
        let speech = RATE + RATE / 10..3 * RATE - RATE / 10;
        // Not a single sample is changed.
        assert_eq!(out[speech.clone()], sound[speech]);
        assert!(out[..RATE / 4].iter().all(|s| *s == 0.0));
        assert!(out[RATE * 3 + RATE * 3 / 5..].iter().all(|s| *s == 0.0));
    }

    #[test]
    fn only_long_silence_is_taken_out() {
        let sound = [vec![0.1, 0.0, -0.1], vec![0.0; HOP], vec![0.2]].concat();
        assert_eq!(without_silence(&sound), vec![0.1, 0.0, -0.1, 0.2]);
        assert!(without_silence(&vec![0.0; HOP]).is_empty());
    }

    #[test]
    fn a_microphone_that_starts_silent_or_is_muted_for_a_while() {
        let mut sound = noise(RATE * 6, 0.02);
        sound[..RATE / 10].fill(0.0);
        sound[RATE * 3..RATE * 4].fill(0.0);
        assert!(clean(&sound, RATE as u32, 160).iter().all(|s| *s == 0.0));
    }

    #[test]
    fn talking_right_away_keeps_the_first_word() {
        // A word of 0.4 s, a gap, then the rest. (Someone who makes no gap at all in the first
        // 0.7 s does lose it: the noise was never heard on its own.)
        let mut sound = voice(2.0, 0.05, RATE);
        sound[RATE * 2 / 5..RATE * 3 / 5].fill(0.0);
        sound.resize(RATE * 3, 0.0);
        let sound: Vec<f32> = sound.iter().zip(noise(RATE * 3, 0.01)).map(|(s, n)| s + n).collect();
        let out = clean(&sound, RATE as u32, 160);
        assert!(rms(&out[RATE / 20..RATE / 5]) > 0.02);
    }

    #[test]
    fn size_of_the_pieces_makes_no_difference() {
        let sound = noisy(0.5, 0.7, 0.01);
        assert_eq!(clean(&sound, RATE as u32, 37), clean(&sound, RATE as u32, sound.len()));
    }

    #[test]
    fn very_short_recordings_work() {
        for len in [0, 1, 255, 256, 257, 5000] {
            assert_eq!(clean(&noise(len, 0.1), RATE as u32, 100).len(), len);
        }
    }

    #[test]
    fn other_rates_become_16_khz() {
        let tone: Vec<f32> = (0..44_100).map(|i| (2.0 * PI * 440.0 * i as f32 / 44_100.0).sin()).collect();
        let (mut resampler, mut out) = (Resampler::new(44_100, 16_000), Vec::new());
        tone.chunks(441).for_each(|part| resampler.push(part, &mut out));
        assert!((out.len() as i32 - 16_000).abs() <= 1, "{} samples", out.len());
        let off = out.iter().enumerate().map(|(i, s)| (s - (2.0 * PI * 440.0 * i as f32 / 16_000.0).sin()).abs()).fold(0.0, f32::max);
        assert!(off < 0.01, "{off}");
    }

    #[test]
    fn check_names_the_problem() {
        let advice = |sound: &[f32]| check(sound).advice();
        assert!(advice(&noise(RATE * 5, 0.01)).starts_with("I didn't hear you talk"));
        assert!(advice(&noisy(1.0, 2.0, 0.001)).contains("sounds fine"));
        assert!(advice(&noisy(1.0, 2.0, 0.03)).contains("a lot of noise"));
        let soft: Vec<f32> = noisy(1.0, 2.0, 0.001).iter().map(|s| s * 0.03).collect();
        assert!(advice(&soft).contains("very softly"));
        let loud: Vec<f32> = noisy(1.0, 2.0, 0.001).iter().map(|s| (s * 30.0).clamp(-1.0, 1.0)).collect();
        assert!(advice(&loud).contains("too loud"));
    }
}
