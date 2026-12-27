//! FUTO ASR4ALL: a small English streaming model (ONNX). A first model turns sound into word
//! pieces, a window at a time; a second one ("PCEC") adds punctuation and capitals and repairs
//! misheard words.
//!
//! Each step sees a window of sound, keeps ("commits") the first part of it and passes its
//! memory on to the next step. The release has six window sizes; this one was the best trade
//! for dictation: nearly as accurate as the largest, and quick on a short sentence.

use std::path::Path;

use anyhow::{anyhow, bail, ensure, Context, Result};
use ort::session::{Session, SessionInputValue};
use ort::value::{Tensor, ValueType};
use serde::Deserialize;

const STREAM: &str = "stream_c64r16";
const PCEC: &str = "pcec_c64";
/// Blank-frame counts between the pause lengths PCEC was trained on.
const PAUSE_THRESHOLDS: [usize; 8] = [1, 2, 4, 8, 16, 32, 64, 128];

/// The parts of `metadata.json` that are used.
#[derive(Deserialize)]
struct Meta {
    blank_id: i64,
    streaming: Streaming,
    pcec: PcecMeta,
}

#[derive(Deserialize)]
struct Streaming {
    samples_per_frame: usize,
}

#[derive(Deserialize)]
struct PcecMeta {
    /// Its own word pieces, not those of the first model.
    vocab: Vec<String>,
    blank_id: i64,
    ctrl: Controls,
    pad_in: i64,
    pause_blackout: i64,
    #[serde(default)]
    real_pause: bool,
}

#[derive(Deserialize)]
struct Controls {
    cap: i64,
    allcaps: i64,
    period: i64,
    comma: i64,
    question: i64,
}

pub struct Asr4All {
    meta: Meta,
    stream: Session,
    pcec: Session,
    flush: Session,
    /// Samples per step.
    window: usize,
    /// Frames kept per step.
    commit: usize,
    filter_cache: Vec<i64>,
    attn_cache: Vec<i64>,
    /// Word pieces per PCEC step, and how many it runs behind.
    block: usize,
    lookahead: usize,
    hidden: usize,
    state: Vec<i64>,
    seen: Vec<i64>,
}

/// One recognised word piece, as PCEC wants it.
struct Piece {
    id: i64,
    /// Average of the model's hidden state over the frames of this piece.
    acoustic: Vec<f32>,
    pause: i64,
}

impl Asr4All {
    pub fn load(dir: &Path, threads: usize) -> Result<Self> {
        let meta = std::fs::read_to_string(dir.join("metadata.json")).context("reading metadata.json")?;
        let meta: Meta = serde_json::from_str(&meta).context("reading metadata.json")?;
        let stream = session(dir, STREAM, threads)?;
        let pcec = session(dir, PCEC, threads)?;
        let flush = session(dir, &format!("{PCEC}_flush"), threads)?;

        // All sizes come from the models themselves.
        let window = last(&input_shape(&stream, &format!("{STREAM}_pcm"))?)?;
        let commit = at(&output_shape(&stream, &format!("{STREAM}_log_probs"))?, 1)?;
        let block = at(&input_shape(&pcec, &format!("{PCEC}_hyp_ids"))?, 1)?;
        let tail = at(&output_shape(&flush, &format!("{PCEC}_tail_slots"))?, 1)?;
        let lookahead = (tail.saturating_sub(1) / 2).checked_sub(block).ok_or_else(|| anyhow!("unexpected model shape"))?;
        ensure!(meta.streaming.samples_per_frame > 0 && commit > 0 && block > 0, "unexpected model shape");
        Ok(Self {
            window,
            commit,
            filter_cache: input_shape(&stream, "filter_cache")?,
            attn_cache: input_shape(&stream, "attn_cache")?,
            block,
            lookahead,
            hidden: last(&output_shape(&stream, &format!("{STREAM}_hidden"))?)?,
            state: input_shape(&pcec, &format!("{PCEC}_state"))?,
            seen: input_shape(&pcec, &format!("{PCEC}_seen"))?,
            meta,
            stream,
            pcec,
            flush,
        })
    }

    /// Transcribes 16 kHz mono samples. `stop` is asked between steps; true gives empty text.
    pub fn transcribe(&mut self, samples: &[f32], stop: impl Fn() -> bool) -> Result<String> {
        let Some(pieces) = self.pieces(samples, &stop)? else { return Ok(String::new()) };
        if pieces.is_empty() {
            return Ok(String::new());
        }
        let slots = self.punctuate(&pieces)?;
        Ok(render(&self.meta.pcec, &slots))
    }

    /// Sound to word pieces; `None` when stopped.
    fn pieces(&mut self, samples: &[f32], stop: &impl Fn() -> bool) -> Result<Option<Vec<Piece>>> {
        let per_frame = self.meta.streaming.samples_per_frame;
        let frames = samples.len() / per_frame;
        let mut filter = Tensor::from_array((self.filter_cache.clone(), vec![0f32; count(&self.filter_cache)]))?.into_dyn();
        let mut attn = Tensor::from_array((self.attn_cache.clone(), vec![0f32; count(&self.attn_cache)]))?.into_dyn();
        let mut pool = Pool::new(self.meta.blank_id);
        for first in (0..frames).step_by(self.commit) {
            if stop() {
                return Ok(None);
            }
            // The window has a fixed size: past the end it is silence.
            let start = first * per_frame;
            let end = samples.len().min(start + self.window);
            let mut pcm = vec![0f32; self.window];
            pcm[..end - start].copy_from_slice(&samples[start..end]);
            let mut outputs = self.stream.run(ort::inputs![
                format!("{STREAM}_pcm") => Tensor::from_array((vec![1i64, self.window as i64], pcm))?,
                "filter_cache" => filter,
                "attn_cache" => attn,
            ])?;
            {
                let (shape, probs) = outputs[format!("{STREAM}_log_probs").as_str()].try_extract_tensor::<f32>()?;
                let (_, hidden) = outputs[format!("{STREAM}_hidden").as_str()].try_extract_tensor::<f32>()?;
                let classes = last(shape)?;
                let kept = self.commit.min(frames - first);
                for (p, h) in probs.chunks_exact(classes).zip(hidden.chunks_exact(self.hidden)).take(kept) {
                    pool.frame(best(p), h);
                }
            }
            filter = take(&mut outputs, &format!("{STREAM}_filter_cache_out"))?;
            attn = take(&mut outputs, &format!("{STREAM}_attn_cache_out"))?;
        }
        Ok(Some(pool.finish()))
    }

    /// The second pass: word pieces to a row of slots with words, capitals and punctuation.
    fn punctuate(&mut self, pieces: &[Piece]) -> Result<Vec<i64>> {
        let mut state = Tensor::from_array((self.state.clone(), vec![0f32; count(&self.state)]))?.into_dyn();
        let mut seen = Tensor::from_array((self.seen.clone(), vec![0i64; count(&self.seen)]))?.into_dyn();
        let mut slots = Vec::new();
        // Its answer runs `lookahead` pieces behind (two slots each); the first ones are warm-up.
        let warm_up = |consumed: usize| 2 * self.lookahead.saturating_sub(consumed);
        let full = pieces.chunks_exact(self.block);
        let rest = full.remainder();
        let mut consumed = 0;
        for block in full {
            let mut inputs = self.features(block)?;
            inputs.push((format!("{PCEC}_state"), state.into()));
            inputs.push((format!("{PCEC}_seen"), seen.into()));
            let mut outputs = self.pcec.run(inputs)?;
            {
                let (_, out) = outputs[format!("{PCEC}_slots").as_str()].try_extract_tensor::<i64>()?;
                let end = (2 * self.block).min(out.len());
                slots.extend_from_slice(&out[warm_up(consumed).min(end)..end]);
            }
            state = take(&mut outputs, &format!("{PCEC}_state_out"))?;
            seen = take(&mut outputs, &format!("{PCEC}_seen_out"))?;
            consumed += self.block;
        }
        let mut inputs = self.features(rest)?;
        inputs.push((format!("{PCEC}_state"), state.into()));
        inputs.push((format!("{PCEC}_seen"), seen.into()));
        inputs.push((format!("{PCEC}_n_real"), Tensor::from_array((Vec::<i64>::new(), vec![rest.len() as i64]))?.into()));
        let outputs = self.flush.run(inputs)?;
        let (_, out) = outputs[format!("{PCEC}_tail_slots").as_str()].try_extract_tensor::<i64>()?;
        let end = (2 * self.lookahead + 2 * rest.len() + 1).min(out.len());
        slots.extend_from_slice(&out[warm_up(consumed).min(end)..end]);
        Ok(slots)
    }

    /// The inputs for one block, filled up past the real pieces.
    fn features(&self, pieces: &[Piece]) -> Result<Vec<(String, SessionInputValue<'static>)>> {
        let n = self.block;
        let mut ids = vec![self.meta.pcec.pad_in; n];
        let mut pauses = vec![self.meta.pcec.pause_blackout; n];
        let mut acoustic = vec![0f32; n * self.hidden];
        for (i, piece) in pieces.iter().enumerate() {
            ids[i] = piece.id;
            if self.meta.pcec.real_pause {
                pauses[i] = piece.pause;
            }
            acoustic[i * self.hidden..(i + 1) * self.hidden].copy_from_slice(&piece.acoustic);
        }
        let row = vec![1i64, n as i64];
        Ok(vec![
            (format!("{PCEC}_hyp_ids"), Tensor::from_array((row.clone(), ids))?.into()),
            (format!("{PCEC}_pause"), Tensor::from_array((row.clone(), pauses))?.into()),
            (format!("{PCEC}_acoustic"), Tensor::from_array((vec![1i64, n as i64, self.hidden as i64], acoustic))?.into()),
            // How strongly to leave a piece alone (for a personal dictionary): not used.
            (format!("{PCEC}_keep"), Tensor::from_array((row, vec![0f32; n]))?.into()),
        ])
    }
}

/// Joins frames into word pieces: repeats belong to one piece, blanks separate them.
struct Pool {
    blank: i64,
    previous: i64,
    blanks: usize,
    /// Piece, sum of the hidden states, frames, and blanks before it.
    open: Option<(i64, Vec<f64>, usize, usize)>,
    pieces: Vec<Piece>,
}

impl Pool {
    fn new(blank: i64) -> Self {
        Self { blank, previous: -1, blanks: 0, open: None, pieces: Vec::new() }
    }

    fn frame(&mut self, id: i64, hidden: &[f32]) {
        if id != self.previous && id != self.blank {
            self.close();
            self.open = Some((id, hidden.iter().map(|&h| h as f64).collect(), 1, self.blanks));
            self.blanks = 0;
        } else if let Some((_, sum, frames, _)) = &mut self.open {
            // A blank also counts for the piece before it.
            sum.iter_mut().zip(hidden).for_each(|(s, &h)| *s += h as f64);
            *frames += 1;
        }
        self.previous = id;
        if id == self.blank {
            self.blanks += 1;
        }
    }

    fn close(&mut self) {
        if let Some((id, sum, frames, blanks)) = self.open.take() {
            self.pieces.push(Piece {
                id,
                acoustic: sum.iter().map(|s| (s / frames as f64) as f32).collect(),
                pause: PAUSE_THRESHOLDS.iter().filter(|&&t| blanks >= t).count() as i64,
            });
        }
    }

    fn finish(mut self) -> Vec<Piece> {
        self.close();
        self.pieces
    }
}

/// Slots to text: words, with capitals and punctuation from the control slots.
fn render(meta: &PcecMeta, slots: &[i64]) -> String {
    #[derive(Clone, Copy, PartialEq)]
    enum Case {
        Plain,
        Capital,
        Upper,
    }
    let ctrl = &meta.ctrl;
    let mut words: Vec<(String, Case, Option<char>)> = Vec::new();
    let mut case = Case::Plain;
    let mut previous = -1;
    for &slot in slots {
        let repeat = slot == previous;
        previous = slot;
        if repeat || slot == meta.blank_id {
            continue;
        }
        let mark = if slot == ctrl.period {
            Some('.')
        } else if slot == ctrl.comma {
            Some(',')
        } else if slot == ctrl.question {
            Some('?')
        } else {
            None
        };
        if slot == ctrl.cap {
            case = Case::Capital;
        } else if slot == ctrl.allcaps {
            case = Case::Upper;
        } else if mark.is_some() {
            if let Some(word) = words.last_mut() {
                word.2 = mark;
            }
        } else if let Some(piece) = usize::try_from(slot).ok().and_then(|i| meta.vocab.get(i)).filter(|p| !p.is_empty()) {
            match words.last_mut() {
                Some(word) if !piece.starts_with(' ') => word.0.push_str(piece),
                _ => words.push((piece.clone(), std::mem::replace(&mut case, Case::Plain), None)),
            }
        }
    }

    let mut out = String::new();
    let mut sentence_start = true;
    for (word, case, mark) in words {
        let word = word.trim();
        if word.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        let mut chars = word.chars();
        if case == Case::Upper {
            out.push_str(&word.to_uppercase());
        } else if case == Case::Capital || sentence_start {
            out.extend(chars.next().into_iter().flat_map(char::to_uppercase));
            out.push_str(chars.as_str());
        } else {
            out.push_str(word);
        }
        out.extend(mark);
        sentence_start = matches!(mark, Some('.' | '?'));
    }
    out
}

fn session(dir: &Path, name: &str, threads: usize) -> Result<Session> {
    // The weights are in one file next to the graphs, which ONNX Runtime finds by itself.
    Session::builder()?
        .with_intra_threads(threads)
        .map_err(|e| anyhow!("{e}"))?
        .commit_from_file(dir.join(format!("{name}.onnx")))
        .with_context(|| format!("loading {name}"))
}

fn input_shape(session: &Session, name: &str) -> Result<Vec<i64>> {
    let input = session.inputs().iter().find(|i| i.name() == name).ok_or_else(|| anyhow!("model has no input {name}"))?;
    fixed_shape(name, input.dtype())
}

fn output_shape(session: &Session, name: &str) -> Result<Vec<i64>> {
    let output = session.outputs().iter().find(|o| o.name() == name).ok_or_else(|| anyhow!("model has no output {name}"))?;
    fixed_shape(name, output.dtype())
}

fn fixed_shape(name: &str, dtype: &ValueType) -> Result<Vec<i64>> {
    let shape = dtype.tensor_shape().ok_or_else(|| anyhow!("{name} is not a tensor"))?;
    if shape.iter().any(|&d| d < 0) {
        bail!("{name} has no fixed size");
    }
    Ok(shape.to_vec())
}

fn at(shape: &[i64], i: usize) -> Result<usize> {
    shape.get(i).map(|&d| d as usize).filter(|&d| d > 0).ok_or_else(|| anyhow!("unexpected model shape {shape:?}"))
}

fn last(shape: &[i64]) -> Result<usize> {
    at(shape, shape.len().wrapping_sub(1))
}

fn count(shape: &[i64]) -> usize {
    shape.iter().product::<i64>() as usize
}

/// The most likely class of one frame (the first one when equal).
fn best(probs: &[f32]) -> i64 {
    let mut top = 0;
    for (i, p) in probs.iter().enumerate() {
        if *p > probs[top] {
            top = i;
        }
    }
    top as i64
}

fn take(outputs: &mut ort::session::SessionOutputs, name: &str) -> Result<ort::value::DynValue> {
    outputs.remove(name).ok_or_else(|| anyhow!("model gave no {name}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta() -> PcecMeta {
        serde_json::from_str(
            r#"{"vocab":["a"," he","llo"," nasa"," is"],"blank_id":99,"pad_in":5,"pause_blackout":9,"real_pause":true,
                "ctrl":{"cap":90,"allcaps":91,"period":92,"comma":93,"question":94}}"#,
        )
        .unwrap()
    }

    #[test]
    fn slots_become_punctuated_text() {
        // Repeats collapse, unless a blank is in between; a sentence starts with a capital.
        assert_eq!(render(&meta(), &[1, 1, 99, 2, 93, 91, 3, 4, 94, 4]), "Hello, NASA is? Is");
        assert_eq!(render(&meta(), &[1, 90, 4, 99, 4]), "He Is is");
        assert_eq!(render(&meta(), &[92, 99]), "");
    }

    #[test]
    fn frames_become_pieces() {
        let mut pool = Pool::new(5);
        for (id, h) in [(5, 9.0), (5, 9.0), (1, 1.0), (1, 2.0), (5, 3.0), (1, 4.0)] {
            pool.frame(id, &[h]);
        }
        let pieces: Vec<_> = pool.finish().into_iter().map(|p| (p.id, p.acoustic[0], p.pause)).collect();
        assert_eq!(pieces, [(1, 2.0, 2), (1, 4.0, 1)]);
    }
}
